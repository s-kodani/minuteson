//! Tauri commands and native storage admission for startup diagnostics.
use mon_startup::startup_attention::Report;
pub(crate) use mon_startup::startup_attention::{Failure, Recovery, Stage, Startup};
use std::path::Path;
use tauri::{Manager, State, WebviewWindow};

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn admit_storage(
    config: &Path,
    root: &Path,
) -> Result<(crate::storage::Storage, crate::bootstrap::Bootstrap), Failure> {
    crate::bootstrap::reset::recover(config, root)
        .map_err(|e| Failure::new(Stage::StorageSelection, e, None, Some(config)))?;
    let selection = crate::bootstrap::Bootstrap::open_for_startup(config, root)
        .map_err(|e| Failure::from_storage(Stage::StorageSelection, e, None, config))?;
    let storage = selection.admit_storage().map_err(|e| {
        Failure::from_storage(
            Stage::StorageAdmission,
            selection.with_salvage_issue(e),
            Some(selection.root()),
            config,
        )
    })?;
    selection.retain_invalid_salvage_journal();
    Ok((storage, selection))
}

pub(crate) fn show(app: &tauri::AppHandle) {
    let startup = app.state::<Startup>();
    let dedicated_salvage = startup
        .snapshot()
        .is_ok_and(|report| report.requires_dedicated_salvage());
    if !dedicated_salvage {
        let availability = crate::startup_reset::availability(app);
        startup.set_reset_availability(availability);
    }
    for label in ["recorder", "recording-confirmation"] {
        if let Some(window) = app.get_webview_window(label) {
            if label == "recorder" {
                let _ = crate::recorder_panel::hide(&window);
            } else {
                let _ = window.hide();
            }
        }
    }
    if let Some(main) = app.get_webview_window("main") {
        // The main entry reads this report before mounting any workspace
        // provider; do not depend on the WebView's early navigation state.
        let _ = main.show();
    }
}
#[tauri::command]
pub(crate) fn get_startup_report(
    window: WebviewWindow,
    startup: State<'_, Startup>,
) -> Result<Report, mon_contracts::AppError> {
    let result: Result<Report, String> = (|| {
        startup.admit_command(window.label(), "get_startup_report")?;
        Ok(startup.snapshot()?.with_recording_progress(|| {
            window
                .state::<crate::recording_recovery::Recovery>()
                .startup_progress()
        }))
    })();
    result.map_err(|message| mon_contracts::AppError::from_command("get_startup_report", message))
}
#[tauri::command]
pub(crate) fn quit_blocked_startup(
    window: WebviewWindow,
    startup: State<'_, Startup>,
) -> Result<(), mon_contracts::AppError> {
    let result: Result<(), String> = (|| {
        startup.admit_command(window.label(), "quit_blocked_startup")?;
        crate::startup_reset::check_idle(window.app_handle())?;
        crate::startup_salvage::require_idle(window.app_handle())?;
        window.app_handle().exit(0);
        Ok(())
    })();
    result.map_err(|message| mon_contracts::AppError::from_command("quit_blocked_startup", message))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn invalid_bootstrap_retains_selection_record_and_never_opens_a_fallback_root() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        std::fs::create_dir(&config).unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o700)).unwrap();
        let record = config.join("bootstrap.json");
        std::fs::write(&record, b"invalid synthetic bootstrap").unwrap();
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
        let root = temp.path().join("must-not-be-opened");
        let failure = match admit_storage(&config, &root) {
            Err(f) => f,
            Ok(_) => panic!("invalid selection admitted"),
        };
        assert_eq!(failure.stage(), Stage::StorageSelection);
        assert!(failure.salvage_available());
        assert!(failure.meeting_root().is_none());
        assert!(!root.exists());
        assert_eq!(
            std::fs::read(record).unwrap(),
            b"invalid synthetic bootstrap"
        );
    }
    #[cfg(any(target_os = "macos", windows))]
    fn admission_failure(config: &Path, root: &Path) -> Failure {
        match admit_storage(config, root) {
            Err(failure) => failure,
            Ok(_) => panic!("unexpected storage admission"),
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn native_startup_salvage_requires_evidence_and_admits_only_the_main_window() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let root = temp.path().join("app-data");
        let (storage, bootstrap) = admit_storage(&config, &root).unwrap();
        let database = storage.root().join("meetings.sqlite3");
        assert!(!admission_failure(&config, &root).salvage_available());
        drop(bootstrap);
        assert!(!admission_failure(&config, &root).salvage_available());
        drop(storage);

        std::fs::write(&database, [b'x'; 100]).unwrap();
        let failure = admission_failure(&config, &root);
        assert_eq!(failure.stage(), Stage::StorageSelection);
        assert!(failure.salvage_available());
        let report = Startup::default();
        report.block(failure).unwrap();
        assert!(report.admit_command("main", "open_salvage").is_ok());
        assert!(report.admit_command("recorder", "open_salvage").is_err());
        assert_eq!(std::fs::read(&database).unwrap(), [b'x'; 100]);
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn damaged_header_at_a_replaced_meeting_root_never_requests_salvage() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let root = temp.path().join("app-data");
        let (storage, bootstrap) = admit_storage(&config, &root).unwrap();
        let selected = storage.root().to_owned();
        drop(storage);
        drop(bootstrap);

        let original = temp.path().join("retained-meetings");
        std::fs::rename(&selected, &original).unwrap();
        std::fs::create_dir(&selected).unwrap();
        let rejected = selected.join("meetings.sqlite3");
        let mut file = std::fs::File::create(&rejected).unwrap();
        file.write_all(b"invalid header").unwrap();
        drop(file);

        let failure = admission_failure(&config, &root);
        assert_eq!(failure.stage(), Stage::StorageSelection);
        assert!(!failure.salvage_available());
        assert!(
            failure
                .message()
                .contains("会議データのファイルが現在のものと一致しません"),
            "{failure:?}"
        );
        assert_eq!(std::fs::read(&rejected).unwrap(), b"invalid header");
        assert!(original.join("meetings.sqlite3").is_file());
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn startup_offers_salvage_for_unverified_meeting_schema_but_not_sqlite_environment_errors() {
        use rusqlite::{ffi, Error::SqliteFailure};
        for code in [
            ffi::SQLITE_BUSY,
            ffi::SQLITE_PERM,
            ffi::SQLITE_FULL,
            ffi::SQLITE_CANTOPEN,
            ffi::SQLITE_IOERR,
        ] {
            let misleading = SqliteFailure(
                ffi::Error::new(code),
                Some("database disk image is malformed".into()),
            );
            assert!(!crate::storage::Storage::is_salvage_blocker(&misleading));
        }
        let corrupt = SqliteFailure(ffi::Error::new(ffi::SQLITE_CORRUPT), None);
        assert!(crate::storage::Storage::is_salvage_blocker(&corrupt));

        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let root = temp.path().join("app-data");
        let (storage, bootstrap) = admit_storage(&config, &root).unwrap();
        mon_storage::test_support::database::set_unrecognized_schema_checksum(&storage);
        drop(storage);
        drop(bootstrap);

        let failure = admission_failure(&config, &root);
        assert_eq!(failure.stage(), Stage::StorageAdmission);
        assert!(failure.salvage_available());
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn unfinished_move_keeps_startup_salvage_unavailable_even_for_an_unverified_schema() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let root = temp.path().join("app-data");
        let target = temp.path().join("destination");
        crate::native_fs::private_directories(&target, false).unwrap();
        let (storage, bootstrap) = admit_storage(&config, &root).unwrap();
        bootstrap
            .begin_move(
                &uuid::Uuid::new_v4().to_string(),
                &uuid::Uuid::new_v4().to_string(),
                &target.canonicalize().unwrap(),
                &"a".repeat(64),
                bootstrap.view().unwrap().revision,
            )
            .unwrap();
        mon_storage::test_support::database::set_unrecognized_schema_checksum(&storage);
        drop(storage);
        drop(bootstrap);

        let failure = admission_failure(&config, &root);
        assert_eq!(failure.stage(), Stage::StorageAdmission);
        assert!(!failure.salvage_available());
        assert_eq!(std::fs::read_dir(target).unwrap().count(), 0);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn unreadable_read_cache_keeps_the_verified_database_available_and_retains_cache_objects() {
        use std::os::unix::fs::DirBuilderExt;
        for kind in [
            "initialization_gap",
            "invalid_ledger",
            "linked_root",
            "attention",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let config = base.join("config");
            let fallback = base.join("legacy");
            let (storage, bootstrap) = admit_storage(&config, &fallback).unwrap();
            let selected = storage.root().to_owned();
            let meeting = storage
                .create_meeting("SYNTHETIC RETAINED MEETING")
                .unwrap();
            let audio = selected.join("retained-audio.flac");
            std::fs::write(&audio, b"SYNTHETIC KEEP AUDIO").unwrap();
            drop(storage);
            drop(bootstrap);
            let controls = || {
                [
                    "meetings.sqlite3",
                    "meetings.sqlite3-wal",
                    "meetings.sqlite3-shm",
                    ".mon-scratch.sqlite3",
                ]
                .map(|name| match std::fs::read(selected.join(name)) {
                    Ok(bytes) => Some(bytes),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => panic!("source control read failed: {e}"),
                })
            };
            let original = controls();
            let record = std::fs::read(config.join("bootstrap.json")).unwrap();
            let cache = config.join(".mon-read-cache");
            let foreign = base.join("foreign");
            std::fs::create_dir(&foreign).unwrap();
            let foreign_payload = foreign.join("keep");
            std::fs::write(&foreign_payload, b"SYNTHETIC FOREIGN DO NOT ERASE").unwrap();
            let mut retained = None;
            let mut bad_ledger = None;
            match kind {
                "initialization_gap" => {
                    std::fs::DirBuilder::new()
                        .mode(0o700)
                        .create(&cache)
                        .unwrap();
                    let file = cache.join("unknown");
                    std::fs::write(&file, b"SYNTHETIC UNOWNED DO NOT ERASE").unwrap();
                    retained = Some(file);
                }
                "invalid_ledger" => {
                    drop(crate::storage::read_cache::Snapshot::create(&config).unwrap());
                    let ledger = cache.join(".mon-scratch.sqlite3");
                    let connection = rusqlite::Connection::open(&ledger).unwrap();
                    connection
                        .execute_batch("CREATE TABLE unknown(value TEXT);")
                        .unwrap();
                    drop(connection);
                    bad_ledger = Some((ledger.clone(), std::fs::read(ledger).unwrap()));
                }
                "linked_root" => std::os::unix::fs::symlink(&foreign, &cache).unwrap(),
                "attention" => {
                    let snapshot = crate::storage::read_cache::Snapshot::create(&config).unwrap();
                    let file = snapshot.path_for_test().join("unknown");
                    std::fs::write(&file, b"SYNTHETIC UNOWNED DO NOT ERASE").unwrap();
                    retained = Some(file);
                    drop(snapshot);
                }
                _ => unreachable!(),
            }
            let (storage, bootstrap) = admit_storage(&config, &fallback).unwrap();
            assert_eq!(storage.root(), selected);
            assert!(!storage.data_write_blocked());
            assert_eq!(
                storage.get_meeting(&meeting.id).unwrap(),
                Some(meeting.clone())
            );
            let diagnostics =
                serde_json::to_value(storage.meeting_list_diagnostics().unwrap()).unwrap();
            let message = diagnostics["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["reason"] == "read_cache")
                .unwrap()["message"]
                .as_str()
                .unwrap();
            assert!(
                message.contains(&format!("対象（起動設定内）: {}", cache.display())),
                "{kind}: {message}"
            );
            assert!(message.contains("一時という名前だけで削除・移動・上書きしない"));
            assert!(message.contains("所有と必要性を確認するまで保持"));
            assert!(message.contains("元の診断:"));
            drop(storage);
            drop(bootstrap);
            assert_eq!(controls(), original, "source controls changed: {kind}");
            assert_eq!(
                std::fs::read(config.join("bootstrap.json")).unwrap(),
                record
            );
            assert_eq!(std::fs::read(&audio).unwrap(), b"SYNTHETIC KEEP AUDIO");
            assert_eq!(
                std::fs::read(foreign_payload).unwrap(),
                b"SYNTHETIC FOREIGN DO NOT ERASE"
            );
            if let Some(file) = retained {
                assert_eq!(
                    std::fs::read(file).unwrap(),
                    b"SYNTHETIC UNOWNED DO NOT ERASE"
                );
            }
            if let Some((ledger, before)) = bad_ledger {
                assert_eq!(std::fs::read(ledger).unwrap(), before);
            }
            if kind == "initialization_gap" {
                assert!(!cache.join(".mon-scratch.sqlite3").exists());
            }
            assert!(std::fs::symlink_metadata(&cache).is_ok());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn broken_scratch_ledger_only_blocks_backup_unless_a_restore_is_pending() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let root = temp.path().join("data");
        let (storage, bootstrap) = admit_storage(&config, &root).unwrap();
        let selected = storage.root().to_owned();
        let meeting = storage.create_meeting("既存会議").unwrap();
        let marker = selected.join("existing-audio.flac");
        std::fs::write(&marker, b"retained synthetic audio").unwrap();
        drop(storage);
        drop(bootstrap);
        let journal = selected.join(".mon-scratch.sqlite3");
        let connection = rusqlite::Connection::open(&journal).unwrap();
        connection
            .execute_batch("CREATE TABLE unknown_object(value TEXT);")
            .unwrap();
        drop(connection);
        let before = std::fs::read(&journal).unwrap();
        let (storage, bootstrap) = admit_storage(&config, &root).unwrap();
        assert_eq!(storage.root(), selected);
        assert!(!storage.common_write_hold());
        assert!(storage
            .prepare_backup_snapshot_for_test(&crate::test_support::never_cancelled)
            .err()
            .unwrap()
            .contains("バックアップに使う一時ファイル"));
        assert!(storage.create_meeting("新規会議").is_ok());
        assert_eq!(
            storage.get_meeting(&meeting.id).unwrap(),
            Some(meeting.clone())
        );
        assert_eq!(
            storage
                .rename_meeting(&meeting.id, "既存会議を編集", meeting.lock_version)
                .unwrap()
                .title,
            "既存会議を編集"
        );
        let s = Startup::default();
        s.set_common_write_hold(storage.common_write_hold())
            .unwrap();
        s.ready().unwrap();
        for _ in 0..3 {
            assert!(s.ready_for_work());
            assert!(s.admit_command("main", "start_data_operation").is_ok());
            assert!(s.admit_command("main", "list_meetings").is_ok());
            assert!(s.admit_command("main", "get_storage_write_state").is_ok());
        }
        drop(storage);
        drop(bootstrap);
        assert_eq!(std::fs::read(&journal).unwrap(), before);
        assert_eq!(std::fs::read(marker).unwrap(), b"retained synthetic audio");
        let db = rusqlite::Connection::open(selected.join("meetings.sqlite3")).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT title FROM meetings WHERE id=?1",
                [&meeting.id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "既存会議を編集"
        );
        db.execute_batch(
            "INSERT INTO restore_batches(batch_id,archive_id,archive_fingerprint,mapping_hash,mapping_count,state,created_at)
             VALUES('pending-batch','archive',printf('%064d',0),printf('%064d',0),0,'prepared',1);
             INSERT INTO maintenance_operations(id,kind,state,restore_batch_id,target_manifest_json,target_hash,progress_json,created_at,updated_at)
             VALUES('pending-restore','restore_addition','prepared','pending-batch','{}',printf('%064d',0),'{}',1,1);",
        ).unwrap();
        drop(db);
        let (storage, _bootstrap) = admit_storage(&config, &root).unwrap();
        assert!(storage.common_write_hold());
        assert!(storage
            .require_data_writable()
            .unwrap_err()
            .contains("前回のバックアップからの復元"));
        assert!(storage.create_meeting("書込み不可").is_err());
        assert_eq!(std::fs::read(&journal).unwrap(), before);
    }
}
