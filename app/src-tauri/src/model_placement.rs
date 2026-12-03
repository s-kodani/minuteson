//! Manual placement is not runtime compatibility or AI readiness. All copying
//! is explicit, create-new-only, bound to a reviewed byte set and durable intent.
pub(crate) mod commands;
#[cfg(unix)]
pub(crate) mod fs;
#[cfg(target_os = "windows")]
#[path = "model_placement/fs_windows.rs"]
pub(crate) mod fs;
use crate::model_inspection::{self, PackageManifest, Report, Role, Source};
use crate::storage::Storage;
use mon_models::placement::canonical_id;
pub(crate) use mon_models::placement::PlacementRecord;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DirectoryIdentity([u64; 3]);
impl DirectoryIdentity {
    pub(crate) fn same_persistent(&self, current: &Self) -> bool {
        let [device, inode, birth] = self.0;
        let [current_device, current_inode, current_birth] = current.0;
        mon_native::identity::matches_persistent_identity(
            (device, inode, birth),
            (current_device, current_inode, current_birth),
            cfg!(target_os = "macos"),
        )
    }
}
pub(crate) fn directory_identity(file: &std::fs::File) -> Result<DirectoryIdentity, String> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let metadata = crate::native_fs::metadata(file).map_err(|e| e.to_string())?;
    if !metadata.is_dir() {
        return Err("モデル保存領域がフォルダーではありません".into());
    }
    let birth = metadata
        .created()
        .map_err(|e| e.to_string())?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos()
        .try_into()
        .map_err(|_| "フォルダー作成時刻が範囲外です")?;
    Ok(DirectoryIdentity([metadata.dev(), metadata.ino(), birth]))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlacementReceipt {
    pub package_id: String,
    pub review_hash: String,
    pub total_bytes: u64,
    pub placement_recorded: bool,
    pub engine_compatibility: String,
    pub ready: bool,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogEntry {
    pub package_id: String,
    pub source_type: String,
    pub download: Option<DownloadIdentity>,
    pub model_name: String,
    pub model_version: String,
    pub quantization: Option<String>,
    pub model_files: Vec<ModelFileIdentity>,
    pub engine: String,
    pub engine_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    pub total_bytes: u64,
    pub placement_recorded: bool,
    pub body_removed: bool,
    pub cleanup_pending: bool,
    pub ready: bool,
    pub review_hash: String,
    pub compatibility: Option<crate::model_compatibility::CheckSummary>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelFileIdentity {
    pub role: crate::model_inspection::Role,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadIdentity {
    pub operation_id: String,
    pub recipe_hash: String,
}
fn check(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("モデル配置を中断しました。未完了の配置は保全します".into())
    } else {
        Ok(())
    }
}

/// Storage root is intentionally separate from the OS app-data model root.
pub(crate) fn place(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    package_id: &str,
    expected_review_hash: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<PlacementReceipt, String> {
    place_with_manifest(
        storage,
        models_root,
        source,
        package_id,
        expected_review_hash,
        None,
        cancelled,
    )
}

pub(crate) fn place_with_manifest(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    package_id: &str,
    expected_review_hash: &str,
    manifest: Option<&PackageManifest>,
    cancelled: &impl Fn() -> bool,
) -> Result<PlacementReceipt, String> {
    {
        if !canonical_id(package_id) {
            return Err("モデル配置の操作IDが不正です".into());
        }
        check(cancelled)?;
        let report = match manifest {
            Some(declared) => model_inspection::inspect_declared(source, declared, cancelled)?,
            None => model_inspection::inspect(source, cancelled)?,
        };
        if report.review_hash != expected_review_hash {
            return Err(
                "検査後にモデル構成・ファイルが変更されています。再検査してください".into(),
            );
        }
        let record = PlacementRecord::from_report(package_id, &report);
        let manifest_bytes = manifest
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| e.to_string())?;
        place_reviewed_with_manifest(
            storage,
            models_root,
            source,
            &report,
            &record,
            manifest_bytes.as_deref(),
            cancelled,
            &|| Ok(()),
        )
    }
}

pub(crate) fn place_reviewed(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    report: &Report,
    record: &PlacementRecord,
    cancelled: &impl Fn() -> bool,
    verify_origin: &impl Fn() -> Result<(), String>,
) -> Result<PlacementReceipt, String> {
    place_reviewed_with_manifest(
        storage,
        models_root,
        source,
        report,
        record,
        None,
        cancelled,
        verify_origin,
    )
}

fn place_reviewed_with_manifest(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    report: &Report,
    record: &PlacementRecord,
    manifest_bytes: Option<&[u8]>,
    cancelled: &impl Fn() -> bool,
    verify_origin: &impl Fn() -> Result<(), String>,
) -> Result<PlacementReceipt, String> {
    let package_id = &record.package_id;
    record.validate()?;
    check(cancelled)?;
    verify_origin()?;
    if report.review_hash != record.review_hash
        || report.manifest != record.manifest
        || report.files != record.files
        || report.manifest_hash != record.source_manifest_hash
    {
        return Err("モデル配置の検査内容と由来が一致しません".into());
    }
    // Serialize/check limits before creating a package or writing DB intent.
    let json = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    if json.len() > 65_536 {
        return Err("配置記録が64KiBを超えています。構成や長いファイル名を見直してください".into());
    }
    let root = fs::Directory::root(models_root)?;
    let required = report
        .total_bytes
        .checked_add(65_536 + 16 * 1024 * 1024)
        .ok_or("モデル配置容量が範囲外です")?;
    if root.available()? < required {
        return Err("モデル管理領域の空き容量が不足しています".into());
    }
    check(cancelled)?;
    if let Some(saved) = storage.model_placement_receipt(record)? {
        // Lost-response retry never creates or overwrites another package.
        if saved.placement_recorded {
            root.verify()?;
            let existing = model_inspection::inspect(&root.path().join(package_id), cancelled)?;
            if existing.review_hash != record.review_hash {
                return Err("配置済みモデルが欠損・変更されています。既存物は保全します".into());
            }
            verify_origin()?;
            return Ok(saved);
        }
        return Err(
            "この操作は未完了です。途中配置を上書きせず、新しい取り込み操作で再試行してください"
                .into(),
        );
    }
    storage.begin_model_placement(record)?;
    let result = (|| {
        check(cancelled)?;
        // UUID directory is created after durable intent, never adopted.
        let destination = root.child(package_id, true)?;
        copy_package(source, report, &destination, manifest_bytes, cancelled)?;
        root.verify()?;
        destination.sync()?;
        let copied = model_inspection::inspect(destination.path(), cancelled)?;
        if copied.review_hash != record.review_hash {
            return Err("配置先の全ファイルが検査済み素材と一致しません".into());
        }
        check(cancelled)?;
        root.verify()?;
        destination.verify()?;
        verify_origin()?;
        storage.finish_model_placement(record)?;
        Ok(PlacementReceipt {
            package_id: package_id.clone(),
            review_hash: record.review_hash.clone(),
            total_bytes: report.total_bytes,
            placement_recorded: true,
            engine_compatibility: "not_verified".into(),
            ready: false,
        })
    })();
    if result.is_err() {
        // Keep partial files and foreign/unknown objects. No guessed cleanup,
        // chmod of existing entries, recursive deletion, or automatic retry.
        if let Err(error) = storage.interrupt_model_placement(record) {
            return Err(format!(
                "配置失敗後の未完了記録を確定できません。再起動して確認してください: {error}"
            ));
        }
    }
    result
}

pub(crate) fn copy_package(
    source: &Path,
    expected: &Report,
    destination: &fs::Directory,
    manifest_bytes: Option<&[u8]>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let mut sources = Vec::new();
    if let Some(bytes) = manifest_bytes {
        check(cancelled)?;
        if bytes.len() > 65_536 || mon_core::hash::sha256_hex(bytes) != expected.manifest_hash {
            return Err("確認した画面の構成とコピーするmanifestが一致しません".into());
        }
        let (mut output, parent) = destination.create(model_inspection::MANIFEST)?;
        output.write_all(bytes).map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        parent.sync()?;
    }
    for (relative, size, hash, executable) in std::iter::once((
        model_inspection::MANIFEST,
        None,
        expected.manifest_hash.as_str(),
        false,
    ))
    .chain(expected.files.iter().map(|f| {
        (
            f.relative_path.as_str(),
            Some(f.actual_size),
            f.actual_hash.as_str(),
            f.role == Role::Executable,
        )
    })) {
        if relative == model_inspection::MANIFEST && manifest_bytes.is_some() {
            continue;
        }
        check(cancelled)?;
        destination.verify()?;
        let mut input = Source::open(&source, relative)?;
        let (mut output, parent) = destination.create(relative)?;
        let mut digest = Sha256::new();
        let mut count = 0_u64;
        let mut buffer = [0_u8; 65_536];
        loop {
            check(cancelled)?;
            let n = input.file.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            count = count
                .checked_add(n as u64)
                .ok_or("モデルコピー容量が範囲外です")?;
            if count > size.unwrap_or(65_536) {
                return Err("コピー中にモデルファイルが増大しました".into());
            }
            output.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
            digest.update(&buffer[..n]);
        }
        if size.is_some_and(|s| s != count)
            || mon_core::hash::sha256_output_hex(digest.finalize()) != hash
        {
            return Err("コピー中に確認済みモデルの容量・SHAが変わりました".into());
        }
        input.verify()?;
        #[cfg(unix)]
        output
            .set_permissions(std::fs::Permissions::from_mode(if executable {
                0o700
            } else {
                0o600
            }))
            .map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        parent.sync()?;
        destination.verify()?;
        sources.push(input);
    }
    check(cancelled)?;
    for source in sources {
        source.verify()?;
    }
    destination.sync()
}

#[cfg(all(test, unix))]
mod tests;
