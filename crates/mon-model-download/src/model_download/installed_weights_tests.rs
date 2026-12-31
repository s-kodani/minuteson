//! ランタイムの更新は、導入済みのパッケージにある重みを取り直さない。
//! すべて合成データで、ネットワークもモデルも使わない。
use super::*;
use crate::model_download_recipe::{ArchiveMember, DownloadSource, RecipeExt};
use crate::model_inspection::{Engine, PackageFile, PackageManifest, Role, Target};
use crate::model_placement::{CatalogEntry, ModelFileIdentity};
use std::path::PathBuf;

const ARCHIVE_URL: &str = "https://fixture.invalid/segmentation.tar";
const SEGMENTATION: &[u8] = b"synthetic segmentation weight";
const NOTICE: &[u8] = b"synthetic segmentation notice";
const EMBEDDING: &[u8] = b"synthetic speaker embedding weight";

fn hash(bytes: &[u8]) -> String {
    mon_core::hash::sha256_hex(bytes)
}

/// 話者分離の定義。`archived` なら、segmentation とその通知は一つのアーカイブから取り出す
/// （pyannote）。そうでなければ、重みを単独で取得する（Nemotron）。
fn recipe(archived: bool) -> Recipe {
    let files = [
        ("models/segmentation.onnx", Role::Segmentation, SEGMENTATION),
        ("notices/segmentation-MIT.txt", Role::Notice, NOTICE),
        ("models/embedding.onnx", Role::SpeakerEmbedding, EMBEDDING),
    ];
    let sources = files
        .iter()
        .map(|(relative, role, _)| {
            let from_archive = archived && *role != Role::SpeakerEmbedding;
            DownloadSource {
                relative_path: (*relative).into(),
                url: if from_archive {
                    ARCHIVE_URL.into()
                } else {
                    format!("https://fixture.invalid/{relative}")
                },
                archive: from_archive.then(|| ArchiveMember {
                    format: "tar".into(),
                    expected_size: 4096,
                    expected_hash: "b".repeat(64),
                    member_path: (*relative).into(),
                }),
            }
        })
        .collect();
    Recipe {
        schema_version: 4,
        manifest: PackageManifest {
            schema_version: 1,
            engine: Engine::Sherpa,
            engine_version: "synthetic".into(),
            model_name: "synthetic diarization".into(),
            model_version: "fixed".into(),
            quantization: None,
            license_ref: "synthetic fixture".into(),
            target: Target::current().unwrap(),
            files: files
                .iter()
                .map(|(relative, role, bytes)| PackageFile {
                    relative_path: (*relative).into(),
                    role: *role,
                    expected_size: Some(bytes.len() as u64),
                    expected_hash: Some(hash(bytes)),
                })
                .collect(),
            backend: None,
        },
        sources,
    }
}

/// 以前のアプリが配置した、実行ファイルを含むパッケージ。
fn installed() -> (tempfile::TempDir, PathBuf, CatalogEntry) {
    let temp = tempfile::tempdir().unwrap();
    // Windows models live under an ordinary absolute path, never a `\\?\` one.
    let root = if cfg!(windows) {
        temp.path().to_path_buf()
    } else {
        temp.path().canonicalize().unwrap()
    };
    let models = root.join("models");
    crate::native_fs::private_directories(&models, false).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let package = models.join(&id);
    crate::native_fs::private_directories(&package, false).unwrap();
    for (relative, bytes) in [
        ("bin/engine", b"earlier engine".as_slice()),
        ("models/segmentation.onnx", SEGMENTATION),
        ("notices/segmentation-MIT.txt", NOTICE),
        ("models/embedding.onnx", EMBEDDING),
    ] {
        let path = crate::native_fs::join(&package, relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let model_files: Vec<_> = [
        (Role::Segmentation, SEGMENTATION),
        (Role::SpeakerEmbedding, EMBEDDING),
    ]
    .into_iter()
    .map(|(role, bytes)| ModelFileIdentity {
        role,
        size: bytes.len() as u64,
        sha256: hash(bytes),
    })
    .collect();
    let entry = CatalogEntry {
        backend_id: None,
        package_id: id,
        source_type: "download".into(),
        download: None,
        model_name: "synthetic diarization".into(),
        model_version: "fixed".into(),
        quantization: None,
        total_bytes: model_files.iter().map(|f| f.size).sum(),
        model_files,
        engine: "sherpa-onnx".into(),
        engine_version: "earlier".into(),
        placement_recorded: true,
        body_removed: false,
        cleanup_pending: false,
        ready: false,
        review_hash: "a".repeat(64),
        compatibility: None,
    };
    (temp, models, entry)
}

/// 重みを一度も取得せずに準備する。単独で取得する通知は重みではないので、取得してよい。
fn prepare_offline(
    models: &Path,
    entry: &CatalogEntry,
    recipe: &Recipe,
) -> Result<DownloadReceipt, String> {
    let entries = std::slice::from_ref(entry);
    let candidates = reuse::candidates(models, entries, recipe);
    let members = reuse::archive_members(models, entries, recipe);
    let mut progress = Vec::new();
    let receipt = stage_with_control(
        &models.parent().unwrap().join("downloads"),
        &uuid::Uuid::new_v4().to_string(),
        recipe,
        &recipe.hash().unwrap(),
        &members,
        &DownloadControl::uninterrupted(&|| false),
        &mut |done, total| progress.push((done, total)),
        None,
        &mut |url, size, sha, output, cancelled, report| {
            if url.ends_with("/notices/segmentation-MIT.txt") {
                std::io::Write::write_all(output, NOTICE).map_err(|e| e.to_string())?;
                report(NOTICE.len() as u64);
                return Ok(());
            }
            candidates
                .iter()
                .find(|c| c.url == url)
                .unwrap_or_else(|| panic!("an installed file was fetched again: {url}"))
                .copy(size, sha, output, cancelled, report)
        },
    )?;
    let total = recipe.transfer_bytes().unwrap();
    assert_eq!(progress.last(), Some(&(total, total)));
    Ok(receipt)
}

#[test]
fn installed_segmentation_and_embedding_weights_are_not_downloaded_again() {
    for archived in [false, true] {
        let (_temp, models, entry) = installed();
        let recipe = recipe(archived);
        let receipt = prepare_offline(&models, &entry, &recipe).unwrap();
        for (relative, bytes) in [
            ("models/segmentation.onnx", SEGMENTATION),
            ("notices/segmentation-MIT.txt", NOTICE),
            ("models/embedding.onnx", EMBEDDING),
        ] {
            assert_eq!(
                std::fs::read(crate::native_fs::join(&receipt.directory, relative)).unwrap(),
                bytes,
                "{archived} {relative}"
            );
        }
        // 以前のパッケージは書き換えない。
        assert!(models.join(&entry.package_id).join("bin/engine").exists());
    }
}

#[test]
fn a_changed_installed_weight_is_refused_instead_of_being_placed() {
    let (_temp, models, entry) = installed();
    let path = crate::native_fs::join(&models.join(&entry.package_id), "models/segmentation.onnx");
    std::fs::write(path, vec![b'x'; SEGMENTATION.len()]).unwrap();
    let error = prepare_offline(&models, &entry, &recipe(true)).unwrap_err();
    assert!(error.contains("SHA256"), "{error}");
}

#[test]
fn an_archive_is_downloaded_unless_one_package_holds_all_of_it() {
    let (_temp, models, entry) = installed();
    let whole = recipe(true);
    assert_eq!(
        reuse::archive_members(&models, std::slice::from_ref(&entry), &whole).len(),
        2
    );
    // アーカイブがライブラリも含むときは、取得して取り出す。
    let mut with_library = whole.clone();
    with_library.manifest.files.push(PackageFile {
        relative_path: "lib/engine.dll".into(),
        role: Role::RuntimeLibrary,
        expected_size: Some(1),
        expected_hash: Some("c".repeat(64)),
    });
    let mut library = with_library.sources[0].clone();
    library.relative_path = "lib/engine.dll".into();
    with_library.sources.push(library);
    assert!(
        reuse::archive_members(&models, std::slice::from_ref(&entry), &with_library).is_empty()
    );
    // 通知か重みが欠けたパッケージは使わない。
    let mut removed = entry.clone();
    removed.body_removed = true;
    assert!(reuse::archive_members(&models, &[removed], &whole).is_empty());
    std::fs::remove_file(crate::native_fs::join(
        &models.join(&entry.package_id),
        "notices/segmentation-MIT.txt",
    ))
    .unwrap();
    assert!(reuse::archive_members(&models, &[entry], &whole).is_empty());
}
