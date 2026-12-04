use super::*;
use std::cell::Cell;
use std::time::{Duration, Instant};

const PAYLOAD: &str = "meetings/synthetic/payload.bin";
const PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

fn add_payload(storage: &Storage) -> PathBuf {
    let path = storage.root().join(PAYLOAD);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, vec![0x6e; PAYLOAD_BYTES]).unwrap();
    path
}

fn copying(target: &Path) -> bool {
    let path = target.join(PAYLOAD);
    std::fs::metadata(path).is_ok_and(|m| m.len() > 0 && m.len() < PAYLOAD_BYTES as u64)
}

struct Fixture {
    storage: Storage,
    bootstrap: Bootstrap,
    base: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let base = tempfile::Builder::new()
            .prefix("mon-issue238-move-")
            .tempdir()
            .unwrap();
        let parent = base.path().canonicalize().unwrap();
        let bootstrap = Bootstrap::open(&parent.join("config"), &parent.join("app-data")).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        storage.create_meeting("same native meeting").unwrap();
        Self {
            base,
            bootstrap,
            storage,
        }
    }
    fn prepared(&self) -> Prepared {
        self.bootstrap
            .prepare_move(
                &self.storage,
                self.base.path(),
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap()
    }
}

#[test]
fn move_confirmation_creates_no_target_and_preserves_same_meeting_and_original_on_cutover() {
    let f = Fixture::new();
    let payload = add_payload(&f.storage);
    let original = f.storage.list_meetings().unwrap()[0].clone();
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    assert_eq!(preview.meeting_count, 1);
    assert_eq!(preview.file_count, Some(2));
    assert!(preview.required_bytes > 0);
    assert!(!preview.destination.exists());
    assert!(f.bootstrap.view().unwrap().pending_operation_id.is_none());
    let receipt = prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &preview.confirmation_id,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.restart_required);
    assert!(f.storage.restart_required());
    assert!(f.storage.create_meeting("must reject old writes").is_err());
    assert!(f.storage.root().join("meetings.sqlite3").exists());
    assert_eq!(
        f.bootstrap.view().unwrap().active_meeting_root,
        f.storage.root()
    );
    let config = f.bootstrap.config.clone();
    let data = f.bootstrap.models_root.parent().unwrap().to_path_buf();
    drop(f.storage);
    drop(f.bootstrap);
    let cold = Bootstrap::open(&config, &data).unwrap();
    assert_eq!(cold.root(), receipt.destination);
    let reopened = cold.open_storage().unwrap();
    let meetings = reopened.list_meetings().unwrap();
    assert_eq!(meetings.len(), 1);
    assert_eq!(meetings[0].id, original.id);
    assert_eq!(
        std::fs::read(reopened.root().join(PAYLOAD)).unwrap(),
        std::fs::read(payload).unwrap()
    );
    reopened
        .create_meeting("new root writable after admission")
        .unwrap();
}

#[test]
fn direct_move_cancel_during_copy_discards_owned_target() {
    let f = Fixture::new();
    let source = add_payload(&f.storage);
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    let cancelled_during_copy = Cell::new(false);
    let outcome = prepared.publish_with_cleanup(
        &f.bootstrap,
        &f.storage,
        &preview.confirmation_id,
        true,
        &|| {
            let partial = copying(&preview.destination);
            if partial {
                cancelled_during_copy.set(true);
            }
            partial
        },
        &|_| {},
    );
    assert!(cancelled_during_copy.get(), "{outcome:?}");
    assert!(outcome.is_err());
    assert!(!preview.destination.exists());
    assert!(source.is_file());
    assert!(f.bootstrap.view().unwrap().kept_moves.is_empty());
    f.storage
        .create_meeting("取消後も旧保存先に書き込める")
        .unwrap();
}

#[test]
fn direct_move_verification_failure_preserves_modified_copy_and_keeps_source() {
    let f = Fixture::new();
    let source = add_payload(&f.storage);
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    let verification_started = Cell::new(false);
    let outcome = prepared.publish_with_cleanup(
        &f.bootstrap,
        &f.storage,
        &preview.confirmation_id,
        true,
        &|| false,
        &|phase| {
            if phase == "verifying" && preview.destination.join(PAYLOAD).exists() {
                verification_started.set(true);
                std::fs::write(preview.destination.join(PAYLOAD), vec![0x66; PAYLOAD_BYTES])
                    .unwrap();
            }
        },
    );
    assert!(verification_started.get(), "{outcome:?}");
    assert!(outcome.is_err());
    assert_eq!(std::fs::read(source).unwrap()[0], 0x6e);
    assert_eq!(
        std::fs::read(preview.destination.join(PAYLOAD)).unwrap()[0],
        0x66
    );
    let view = f.bootstrap.view().unwrap();
    assert_eq!(view.meeting_root, f.storage.root());
    assert!(view
        .kept_moves
        .iter()
        .any(|entry| entry.interrupted && entry.destination == preview.destination));
    f.storage
        .create_meeting("失敗後も旧保存先に書き込める")
        .unwrap();
}

#[test]
fn direct_move_keeps_completed_deletion_as_history_without_blocking_new_writes() {
    use crate::analysis_worker::AnalysisController;
    use crate::storage::deletion::operations::Prepared as Deletion;

    let f = Fixture::new();
    let removed = f.storage.create_meeting("削除済みの会議").unwrap();
    let analysis = AnalysisController::default();
    {
        let lease = analysis
            .begin_data_maintenance(false, false, &|| false)
            .unwrap();
        let mut deletion = Deletion::fresh_directory(&f.storage, &removed.id, &|| false).unwrap();
        let review = deletion.preview();
        let outcome = deletion
            .execute(
                &f.storage,
                &lease,
                &review.confirmation_id,
                false,
                &|| false,
                &|_| {},
            )
            .unwrap();
        assert!(outcome.deleted);
    }
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &preview.confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    drop(prepared);
    drop(f.storage);
    drop(f.bootstrap);

    let bootstrap = Bootstrap::open(
        &f.base.path().join("config"),
        &f.base.path().join("app-data"),
    )
    .unwrap();
    let storage = bootstrap.open_storage().unwrap();
    assert_eq!(storage.root(), preview.destination);
    assert!(storage.get_meeting(&removed.id).unwrap().is_none());
    storage.create_meeting("移動後の新規会議").unwrap();
    let database = storage.root().join("meetings.sqlite3");
    drop(storage);
    let db =
        rusqlite::Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let deletion_history: i64 = db.query_row(
        "SELECT count(*) FROM maintenance_operations WHERE kind='delete_meeting' AND state='completed'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(deletion_history, 1);
}

#[test]
fn direct_move_crash_child() {
    let Some(root) = std::env::var_os("MON_TEST_MOVE_CRASH_ROOT").map(PathBuf::from) else {
        return;
    };
    let bootstrap = Bootstrap::open(&root.join("config"), &root.join("app-data")).unwrap();
    let storage = bootstrap.open_storage().unwrap();
    storage.create_meeting("中断まで保持する会議").unwrap();
    add_payload(&storage);
    let mut prepared = bootstrap
        .prepare_move(&storage, &root, &|| false, &|_| {})
        .unwrap();
    let preview = prepared.preview();
    prepared
        .publish_with_cleanup(
            &bootstrap,
            &storage,
            &preview.confirmation_id,
            true,
            &|| {
                if copying(&preview.destination) {
                    std::fs::write(root.join("copying"), &preview.operation_id).unwrap();
                    loop {
                        std::thread::park_timeout(Duration::from_secs(1));
                    }
                }
                false
            },
            &|_| {},
        )
        .unwrap();
    panic!("コピー途中の停止位置まで到達しませんでした");
}

fn add_cleanup_files(storage: &Storage) -> (String, [PathBuf; 2]) {
    let meeting = storage.create_meeting("削除を確認する会議").unwrap();
    let paths = ["a.bin", "b.bin"].map(|name| {
        let relative = PathBuf::from("meetings").join(&meeting.id).join(name);
        let file = storage.root().join(&relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"synthetic asset").unwrap();
        storage
            .register_ready_meeting_asset(&meeting.id, &relative, "application/octet-stream")
            .unwrap();
        relative
    });
    (meeting.id, paths)
}

fn schedule_cleanup(bootstrap: &Bootstrap, storage: &Storage, base: &Path) -> PathBuf {
    let mut review = bootstrap
        .prepare_move(storage, base, &|| false, &|_| {})
        .unwrap();
    let preview = review.preview();
    let receipt = review
        .publish_with_cleanup(
            bootstrap,
            storage,
            &preview.confirmation_id,
            true,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.delete_source);
    assert!(bootstrap
        .cleanup_old_copy_after_startup(storage, &|_, _| {})
        .is_err());
    receipt.destination
}

#[test]
fn direct_move_cleanup_deletes_confirmed_assets_and_old_db_only_after_restart() {
    let f = Fixture::new();
    let (meeting, files) = add_cleanup_files(&f.storage);
    let unregistered = add_payload(&f.storage);
    let source = f.storage.root().to_owned();
    let target = schedule_cleanup(&f.bootstrap, &f.storage, f.base.path());
    assert!(source.join("meetings.sqlite3").is_file());
    assert!(files.iter().all(|path| source.join(path).is_file()));
    drop(f.storage);
    drop(f.bootstrap);
    let bootstrap = Bootstrap::open(
        &f.base.path().join("config"),
        &f.base.path().join("app-data"),
    )
    .unwrap();
    let storage = bootstrap.open_storage().unwrap();
    let progress = Cell::new(0);
    let notice = bootstrap
        .cleanup_old_copy_after_startup(&storage, &|completed, total| {
            assert!(completed <= total);
            progress.set(completed);
        })
        .unwrap();
    assert!(progress.get() >= 3);
    assert!(notice.unwrap().contains("所有を確認できない"));
    assert!(unregistered.is_file());
    assert!(!source.join("meetings.sqlite3").exists());
    assert!(files
        .iter()
        .all(|path| !source.join(path).exists() && target.join(path).is_file()));
    assert!(storage.get_meeting(&meeting).unwrap().is_some());
    bootstrap
        .cleanup_old_copy_after_startup(&storage, &|_, _| panic!("完了済みの削除を繰り返しました"))
        .unwrap();
}

#[test]
fn direct_move_cleanup_failure_notifies_and_keeps_the_new_database_writable() {
    let f = Fixture::new();
    let (meeting, files) = add_cleanup_files(&f.storage);
    let source = f.storage.root().to_owned();
    let target = schedule_cleanup(&f.bootstrap, &f.storage, f.base.path());
    drop(f.storage);
    drop(f.bootstrap);

    let bootstrap = Bootstrap::open(
        &f.base.path().join("config"),
        &f.base.path().join("app-data"),
    )
    .unwrap();
    let storage = bootstrap.open_storage().unwrap();
    let message = bootstrap
        .cleanup_old_copy_after_startup(&storage, &|completed, _| {
            if completed == 1 {
                std::fs::write(source.join(&files[1]), b"externally replaced").unwrap();
            }
        })
        .unwrap_err();
    assert!(
        message.contains("次回起動時") && message.contains(&source.display().to_string()),
        "{message}"
    );
    assert!(!source.join(&files[0]).exists());
    assert_eq!(
        std::fs::read(source.join(&files[1])).unwrap(),
        b"externally replaced"
    );
    assert!(source.join("meetings.sqlite3").is_file());
    assert_eq!(storage.root(), target);
    assert!(storage.get_meeting(&meeting).unwrap().is_some());
    storage
        .create_meeting("コピー元の削除失敗後も書き込める")
        .unwrap();
}

#[test]
fn direct_move_cleanup_crash_child() {
    let Some(root) = std::env::var_os("MON_TEST_MOVE_CLEANUP_ROOT").map(PathBuf::from) else {
        return;
    };
    let bootstrap = Bootstrap::open(&root.join("config"), &root.join("app-data")).unwrap();
    let storage = bootstrap.open_storage().unwrap();
    let (meeting, files) = add_cleanup_files(&storage);
    let source = storage.root().to_owned();
    let target = schedule_cleanup(&bootstrap, &storage, &root);
    let details = serde_json::to_vec(&(source, target, meeting, files)).unwrap();
    drop(storage);
    drop(bootstrap);
    let bootstrap = Bootstrap::open(&root.join("config"), &root.join("app-data")).unwrap();
    let storage = bootstrap.open_storage().unwrap();
    bootstrap
        .cleanup_old_copy_after_startup(&storage, &|completed, _| {
            if completed == 1 {
                std::fs::write(root.join("cleanup-in-progress"), &details).unwrap();
                loop {
                    std::thread::park_timeout(Duration::from_secs(1));
                }
            }
        })
        .unwrap();
    panic!("削除途中の停止位置まで到達しませんでした");
}

#[test]
fn direct_move_cleanup_process_kill_resumes_only_for_the_selected_new_root() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().canonicalize().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bootstrap::movement::tests::direct_move_cleanup_crash_child",
            "--nocapture",
        ])
        .env("MON_TEST_MOVE_CLEANUP_ROOT", &root)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let (source, target, meeting, files): (PathBuf, PathBuf, String, [PathBuf; 2]) = loop {
        if let Ok(bytes) = std::fs::read(root.join("cleanup-in-progress")) {
            if let Ok(details) = serde_json::from_slice(&bytes) {
                break details;
            }
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "コピー元の削除中に終了できませんでした"
        );
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("削除中の停止位置の待機時間を超えました");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(!source.join(&files[0]).exists() && source.join(&files[1]).is_file());
    let bootstrap = Bootstrap::open(&root.join("config"), &root.join("app-data")).unwrap();
    let storage = bootstrap.open_storage().unwrap();
    assert_eq!(storage.root(), target);
    assert!(storage.get_meeting(&meeting).unwrap().is_some());
    bootstrap
        .cleanup_old_copy_after_startup(&storage, &|_, _| {})
        .unwrap();
    assert!(!source.join(&files[1]).exists() && !source.join("meetings.sqlite3").exists());
    assert!(files.iter().all(|path| target.join(path).is_file()));
    storage.create_meeting("削除再開後も書き込める").unwrap();
}

#[test]
fn direct_move_process_kill_during_copy_notifies_after_reopen() {
    // 子プロセスを終了するため、アプリの保存先とは独立した合成データを使う。
    let base = tempfile::tempdir().unwrap();
    let root = base.path().canonicalize().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bootstrap::movement::tests::direct_move_crash_child",
            "--nocapture",
        ])
        .env("MON_TEST_MOVE_CRASH_ROOT", &root)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let operation = loop {
        if let Ok(operation) = std::fs::read_to_string(root.join("copying")) {
            if uuid(&operation) {
                break operation;
            }
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "コピー中の終了を待たずに子プロセスが終了しました"
        );
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("コピー中の停止位置の待機時間を超えました");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());

    let bootstrap = Bootstrap::open(&root.join("config"), &root.join("app-data")).unwrap();
    let storage = bootstrap.open_storage().unwrap();
    assert_eq!(storage.list_meetings().unwrap().len(), 1);
    assert_eq!(
        std::fs::metadata(storage.root().join(PAYLOAD))
            .unwrap()
            .len(),
        PAYLOAD_BYTES as u64
    );
    let target = root.join(format!("MON-meetings-{operation}"));
    assert!(copying(&target));
    let view = bootstrap.view().unwrap();
    assert_eq!(view.meeting_root, storage.root());
    assert!(view.pending_operation_id.is_none());
    assert!(view
        .kept_moves
        .iter()
        .any(|entry| entry.interrupted && entry.destination == target));
    storage
        .create_meeting("再起動後も旧保存先に書き込める")
        .unwrap();
}

#[test]
fn move_confirmation_requires_refresh_after_edits_and_never_uses_wrong_confirmation() {
    let f = Fixture::new();
    let mut prepared = f.prepared();
    let before = prepared.preview();
    assert!(prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &Uuid::new_v4().to_string(),
            &crate::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    f.storage.create_meeting("after confirmation").unwrap();
    assert!(prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &before.confirmation_id,
            &crate::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert!(!before.destination.exists());
    assert!(f.bootstrap.view().unwrap().pending_operation_id.is_none());
    assert!(!f.storage.restart_required());
    prepared
        .refresh(
            &f.bootstrap,
            &f.storage,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let refreshed = prepared.preview();
    assert_ne!(refreshed.confirmation_id, before.confirmation_id);
    assert_eq!(refreshed.operation_id, before.operation_id);
    assert_eq!(refreshed.meeting_count, 2);
    prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &refreshed.confirmation_id,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
}

#[test]
fn direct_move_detects_same_length_source_edit_after_confirmation() {
    let f = Fixture::new();
    let source = add_payload(&f.storage);
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    std::fs::write(source, vec![0x64; PAYLOAD_BYTES]).unwrap();
    let error = prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &preview.confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap_err();
    assert!(error.contains("再確認"), "{error}");
    assert!(!preview.destination.exists());
}

#[test]
fn move_parent_substitution_collision_and_excluded_roots_are_refused_without_adoption() {
    for failure in ["parent", "collision", "revision"] {
        let f = Fixture::new();
        let chosen = f.base.path().join("chosen");
        std::fs::create_dir(&chosen).unwrap();
        let mut prepared = f
            .bootstrap
            .prepare_move(
                &f.storage,
                &chosen,
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap();
        let preview = prepared.preview();
        match failure {
            "parent" => {
                if let Err(error) = std::fs::rename(&chosen, f.base.path().join("retained-parent"))
                {
                    if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32)) {
                        continue;
                    }
                    panic!("合成データの保存先フォルダーを置き換えられません: {error}");
                }
                std::fs::create_dir(&chosen).unwrap();
                std::fs::write(chosen.join("foreign"), b"retain").unwrap();
            }
            "collision" => std::fs::write(&preview.destination, b"retain").unwrap(),
            "revision" => {
                let mut state = f.bootstrap.state.lock().unwrap();
                let mut record = state.loaded.as_ref().unwrap().record.clone();
                record.revision += 1;
                f.bootstrap.write(&mut state, record).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            prepared
                .publish(
                    &f.bootstrap,
                    &f.storage,
                    &preview.confirmation_id,
                    &crate::test_support::never_cancelled,
                    &|_| {}
                )
                .is_err(),
            "{failure}"
        );
        assert!(f.bootstrap.view().unwrap().pending_operation_id.is_none());
        assert!(!f.storage.restart_required());
        if failure == "collision" {
            assert_eq!(std::fs::read(&preview.destination).unwrap(), b"retain");
        }
        if failure == "parent" {
            assert_eq!(std::fs::read(chosen.join("foreign")).unwrap(), b"retain");
        }
    }
    let f = Fixture::new();
    for root in [f.storage.root().to_path_buf(), f.bootstrap.config.clone()] {
        assert!(f
            .bootstrap
            .prepare_move(
                &f.storage,
                &root,
                &crate::test_support::never_cancelled,
                &|_| {}
            )
            .is_err());
    }
    std::fs::create_dir_all(&f.bootstrap.models_root).unwrap();
    assert!(f
        .bootstrap
        .prepare_move(
            &f.storage,
            &f.bootstrap.models_root,
            &crate::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
}
