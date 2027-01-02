//! 保存先を一通り使い、直下の全項目が初期化の一覧にあることを確かめる。
//! 直下に名前を足して `mon_native::layout` に入れ忘れると、ここが失敗する。

use mon_admission::Admission;
use mon_models::engine::resident::Snapshot;
use mon_native::layout;
use mon_startup::bootstrap::{admit_storage, reset};
use mon_storage::storage::deletion::operations;
use mon_storage::test_support::wav_receipts::{record, save};
use std::{collections::BTreeSet, path::Path};

fn names(root: &Path) -> BTreeSet<String> {
    std::fs::read_dir(root)
        .unwrap()
        .map(|item| item.unwrap().file_name().into_string().unwrap())
        .collect()
}

/// 保存先とアプリのデータフォルダー（Windows では同じ場所）の直下にあってよい名前。
fn unlisted(root: &Path) -> Vec<String> {
    names(root)
        .into_iter()
        .filter(|name| {
            !(layout::reset_removes_meeting(name)
                || layout::reset_removes_data(name)
                || [
                    layout::LOCK_FILE,
                    layout::RESET_PENDING,
                    layout::JOB_HISTORY,
                ]
                .contains(&name.as_str())
                // macOS の保存先は、アプリのデータフォルダーの下の `data`。
                || name == "data" && root.join(name).join(layout::DATABASE).is_file())
        })
        .collect()
}

#[test]
fn everything_created_directly_under_the_data_folders_is_listed_for_reset() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (data, config) = (base.join("app-data"), base.join("config"));
    for path in [&data, &config] {
        mon_native::fs::private_directories(path, false).unwrap();
    }
    let (storage, bootstrap) = admit_storage(&config, &data)
        .map_err(|error| format!("{error:?}"))
        .unwrap();
    let root = storage.root().to_owned();

    let captures: Vec<_> = (0..2).map(|_| record(&storage, 1, 160)).collect();
    for capture in &captures {
        save(&storage, capture);
    }
    let analysis = Admission::default();
    let lease = analysis
        .begin_data_maintenance(false, false, &|| false)
        .unwrap();
    mon_storage::test_support::delete_meeting_audio_with_admission(
        &storage,
        &captures[0].meeting_id,
        &lease,
    )
    .unwrap();
    let mut deletion =
        operations::Prepared::fresh_directory(&storage, &captures[1].meeting_id, &|| false)
            .unwrap();
    let preview = deletion.preview();
    deletion
        .execute(
            &storage,
            &lease,
            &preview.confirmation_id,
            true,
            &|| false,
            &|_| {},
        )
        .unwrap();
    drop(lease);

    // 固定版の推論の実行ファイルの写し。
    let bundle = base.join("bundle");
    std::fs::create_dir(&bundle).unwrap();
    let worker = bundle.join("mon-llama-worker.exe");
    std::fs::write(&worker, b"worker").unwrap();
    let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
        "protocol": 1,
        "engine": "llama",
        "name": "mon-llama-worker.exe",
        "bytes": 6,
        "sha256": mon_core::hash::sha256_hex(b"worker"),
    }))
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    snapshot.resolve_from(&root, || Ok(worker)).unwrap();

    // 追加復元の確認中は、作業領域も直下にある。
    let archive = base.join("listed.monbackup");
    storage.create_backup_archive(&archive, &|| false).unwrap();
    let restore = storage
        .prepare_additive_restore(&archive, &|| false, &|_| {})
        .unwrap();
    let created = names(&root);
    for expected in [
        layout::DATABASE,
        layout::MEETINGS,
        layout::INFERENCE_RUNTIMES,
    ] {
        assert!(created.contains(expected), "{expected}: {created:?}");
    }
    assert!(
        created
            .iter()
            .any(|name| name.starts_with(layout::STAGE_PREFIX)),
        "{created:?}"
    );
    for folder in [&root, &data] {
        assert_eq!(unlisted(folder), Vec::<String>::new(), "{folder:?}");
    }
    drop(restore);
    drop(storage);
    drop(bootstrap);

    let bootstrap = reset::open(&config, &data).unwrap();
    let selection = reset::inspect(&bootstrap, &data).unwrap();
    reset::execute(
        bootstrap,
        &selection,
        &uuid::Uuid::new_v4().to_string(),
        None,
        &|_| {},
    )
    .unwrap();
    assert!(!root.join(layout::INFERENCE_RUNTIMES).exists());
    assert!(!root
        .join(layout::MEETINGS)
        .join(&captures[0].meeting_id)
        .exists());
    for folder in [&root, &data] {
        assert_eq!(unlisted(folder), Vec::<String>::new(), "{folder:?}");
    }
}
