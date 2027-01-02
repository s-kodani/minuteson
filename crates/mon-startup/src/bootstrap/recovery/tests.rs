use super::fixture::*;
use super::*;

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn changed_device_updates_bootstrap_without_recovery_and_is_idempotent() {
    let f = Fixture::new();
    let (b, s) = f.start();
    assert!(b.startup_recovery_view(&s).unwrap().is_none());
    let meeting = s.create_meeting("再起動後も保持").unwrap();
    drop(s);
    drop(b);
    f.change_device();
    let (b, s) = f.start();
    let record = b.read().unwrap().unwrap().record;
    assert_eq!(record.current, Root::metadata(b.root()).unwrap());
    let saved = std::fs::read(f.config.join(NAME)).unwrap();
    drop(s);
    drop(b);
    for _ in 0..2 {
        let (b, s) = f.start();
        assert_eq!(s.list_meetings().unwrap(), vec![meeting.clone()]);
        assert!(!s.data_write_blocked());
        assert_eq!(std::fs::read(f.config.join(NAME)).unwrap(), saved);
        assert!(b.recovery_view().unwrap().is_none());
        assert!(!std::fs::read_dir(&f.config).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".bootstrap-recovery-")
        }));
    }
}

// Windows の既定の保存先は app 自体で、旧領域を同じフォルダー内へ退避する前提が macOS 固有
#[cfg(unix)]
#[test]
fn copied_root_retains_stale_scratch_and_audio_and_uses_new_workspace() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let meeting = s.create_meeting("コピーから復旧").unwrap();
    let root = b.root().to_owned();
    std::fs::create_dir_all(root.join("meetings/audio")).unwrap();
    std::fs::write(root.join("meetings/audio/keep.flac"), b"preserved audio").unwrap();
    drop(s);
    drop(b);
    let old_root = f.data.join("retained");
    std::fs::rename(&root, &old_root).unwrap();
    copy_tree(&old_root, &root);
    let scratch = std::fs::read(root.join(".mon-scratch.sqlite3")).unwrap();
    // A rejected old read-cache must not be opened or erased on this path.
    std::fs::create_dir(f.config.join(".mon-read-cache")).unwrap();
    std::fs::write(f.config.join(".mon-read-cache/unknown"), b"retained cache").unwrap();
    let (b, s) = f.start();
    assert_eq!(s.list_meetings().unwrap(), vec![meeting]);
    assert!(!s.data_write_blocked());
    assert_eq!(b.recovery_view().unwrap().unwrap().kind, "copy_restored");
    assert_eq!(
        std::fs::read(root.join(".mon-scratch.sqlite3")).unwrap(),
        scratch
    );
    assert_eq!(
        std::fs::read(root.join("meetings/audio/keep.flac")).unwrap(),
        b"preserved audio"
    );
    assert_eq!(
        std::fs::read(f.config.join(".mon-read-cache/unknown")).unwrap(),
        b"retained cache"
    );
    s.create_meeting("復旧後の新規会議").unwrap();
    let backup = f._temp.path().join("after-recovery.monbackup");
    s.create_backup_archive(&backup, &crate::test_support::never_cancelled)
        .unwrap();
    assert!(backup.exists());
}

#[test]
fn relocation_after_rebinding_uses_current_journal_and_cache_generation() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let meeting = s.create_meeting("復旧後に移動").unwrap();
    drop(s);
    drop(b);
    f.change_birth();
    std::fs::create_dir(f.config.join(".mon-read-cache")).unwrap();
    std::fs::write(f.config.join(".mon-read-cache/unknown"), b"retained").unwrap();
    let (b, s) = f.start();
    let chosen = f._temp.path().canonicalize().unwrap().join("chosen");
    std::fs::create_dir(&chosen).unwrap();
    let mut prepared = b
        .prepare_move(&s, &chosen, &crate::test_support::never_cancelled, &|_| {})
        .unwrap();
    let preview = prepared.preview();
    let receipt = prepared
        .publish(
            &b,
            &s,
            &preview.confirmation_id,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    drop(prepared);
    drop(s);
    drop(b);
    let (b, s) = f.start();
    assert_eq!(b.root(), receipt.destination);
    assert_eq!(s.list_meetings().unwrap(), vec![meeting]);
    assert!(!s.data_write_blocked());
    assert_eq!(
        std::fs::read(f.config.join(".mon-read-cache/unknown")).unwrap(),
        b"retained"
    );
}

#[test]
fn copied_database_is_adopted_but_empty_or_foreign_schema_preserves_configuration() {
    for case in ["copy", "empty", "foreign", "corrupt"] {
        let f = Fixture::new();
        let (b, s) = f.start();
        let meeting = s.create_meeting("保持する会議").unwrap();
        let root = b.root().to_owned();
        drop(s);
        drop(b);
        let db = root.join("meetings.sqlite3");
        let retained = root.join("retained.db");
        std::fs::rename(&db, &retained).unwrap();
        match case {
            "copy" => {
                std::fs::copy(&retained, &db).unwrap();
            }
            "empty" => {
                rusqlite::Connection::open(&db)
                    .unwrap()
                    .execute_batch("VACUUM;")
                    .unwrap();
            }
            "foreign" => {
                rusqlite::Connection::open(&db)
                    .unwrap()
                    .execute_batch("CREATE TABLE foreign_data(id);")
                    .unwrap();
            }
            _ => std::fs::write(&db, vec![b'x'; 4096]).unwrap(),
        }
        let config = std::fs::read(f.config.join(NAME)).unwrap();
        if case == "copy" {
            assert_eq!(f.start().1.list_meetings().unwrap(), vec![meeting]);
        } else {
            assert!(Bootstrap::open(&f.config, &f.data).is_err(), "{case}");
            assert_eq!(std::fs::read(f.config.join(NAME)).unwrap(), config);
        }
        assert!(retained.exists());
    }
}

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn runtime_database_replacement_remains_rejected_after_rebinding() {
    let f = Fixture::new();
    let (b, s) = f.start();
    drop(s);
    drop(b);
    f.change_device();
    let (b, s) = f.start();
    let db = b.root().join("meetings.sqlite3");
    let metadata = crate::native_fs::symlink_metadata(&db).unwrap();
    let current = Identity::read(&metadata).unwrap();
    let mut previous = current.clone();
    previous.device += 100;
    assert!(previous.same_persistent(&current));
    assert!(!previous.matches(&metadata));
    std::fs::rename(&db, db.with_extension("retained")).unwrap();
    std::fs::copy(db.with_extension("retained"), &db).unwrap();
    assert!(b.view().is_err());
    assert!(b.initialize(&s).is_err());
}

#[test]
fn pending_maintenance_is_retained_readonly_across_restarts() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let meeting = s.create_meeting("中断操作を保持").unwrap();
    mon_storage::test_support::database::seed_revision_prune_attention(
        &s,
        &Uuid::new_v4().to_string(),
    );
    drop(s);
    drop(b);
    f.change_birth();
    for _ in 0..2 {
        let (b, s) = f.start();
        assert_eq!(s.list_meetings().unwrap(), vec![meeting.clone()]);
        assert!(s.data_write_blocked());
        assert!(s.create_meeting("禁止").is_err());
        assert!(s.require_data_writable().is_err());
        assert!(b.recovery_view().unwrap().unwrap().review_required);
        assert!(
            b.startup_recovery_view(&s)
                .unwrap()
                .unwrap()
                .review_required
        );
        assert_eq!(
            mon_storage::test_support::database::maintenance_state(&s),
            "attention"
        );
        drop(s);
        drop(b);
    }
}

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn device_number_refresh_reconciles_an_existing_review_on_the_same_startup() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let database = b.root().join("meetings.sqlite3");
    let operation = Uuid::new_v4().to_string();
    mon_storage::test_support::database::seed_revision_prune_attention(&s, &operation);
    drop(s);
    drop(b);
    f.change_birth();
    let (b, s) = f.start();
    let previous = b.read().unwrap().unwrap().record;
    assert!(previous.recovery.as_ref().unwrap().needs_review());
    drop(s);
    drop(b);
    let db = rusqlite::Connection::open(database).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE maintenance_operations SET state='completed', updated_at=updated_at+1 WHERE id=?1 AND state='attention'",
            [&operation]
        )
        .unwrap(),
        1
    );
    drop(db);
    f.change_device();

    let b = Bootstrap::open(&f.config, &f.data).unwrap();
    let current = b.read().unwrap().unwrap().record;
    assert_eq!(current.current, Root::metadata(b.root()).unwrap());
    assert_eq!(current.revision, previous.revision + 2);
    let current = current.recovery.unwrap();
    assert_eq!(current.id, previous.recovery.unwrap().id);
    assert!(!current.needs_review());
    assert!(!b.open_storage().unwrap().data_write_blocked());
}

/// 起動1回で、DB全体の検査を行った回数。
fn inspections_in_one_start(f: &Fixture) -> usize {
    let before = mon_storage::test_support::rebinding_inspections();
    let (b, s) = f.start();
    drop(s);
    drop(b);
    mon_storage::test_support::rebinding_inspections() - before
}

#[test]
fn full_inspection_runs_only_on_the_recovered_start_and_while_review_remains() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let database = b.root().join("meetings.sqlite3");
    let meeting = s.create_meeting("復旧後も保持").unwrap();
    let operation = Uuid::new_v4().to_string();
    mon_storage::test_support::database::seed_revision_prune_attention(&s, &operation);
    drop(s);
    drop(b);
    f.change_birth();
    // 復旧した起動は写しを1回検査し、同じ実体の本体は検査し直さない。
    assert_eq!(inspections_in_one_start(&f), 1);
    // 確認が残っている間は、再起動しても同じ。
    assert_eq!(inspections_in_one_start(&f), 1);

    let db = rusqlite::Connection::open(database).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE maintenance_operations SET state='completed', updated_at=updated_at+1 WHERE id=?1 AND state='attention'",
            [&operation]
        )
        .unwrap(),
        1
    );
    drop(db);
    // 確認が済んだことを確かめる起動は、その確かめの1回だけ。
    assert_eq!(inspections_in_one_start(&f), 1);
    // 以後の起動は、通常の起動と同じで全体の検査をしない。
    assert_eq!(inspections_in_one_start(&f), 0);
    assert_eq!(inspections_in_one_start(&f), 0);
    let (b, s) = f.start();
    assert_eq!(s.list_meetings().unwrap(), vec![meeting]);
    assert!(!s.data_write_blocked());
    assert!(!b.recovery_view().unwrap().unwrap().review_required);
}

#[test]
fn a_recovery_without_review_is_inspected_only_on_that_start() {
    let f = Fixture::new();
    let (b, s) = f.start();
    drop(s);
    drop(b);
    f.change_birth();
    assert_eq!(inspections_in_one_start(&f), 1);
    assert_eq!(inspections_in_one_start(&f), 0);
}

#[test]
fn a_corrupt_database_is_refused_on_recovery_and_while_review_remains() {
    for review in [false, true] {
        let f = Fixture::new();
        let (b, s) = f.start();
        let database = b.root().join("meetings.sqlite3");
        s.create_meeting("壊れる会議").unwrap();
        if review {
            mon_storage::test_support::database::seed_revision_prune_attention(
                &s,
                &Uuid::new_v4().to_string(),
            );
        }
        drop(s);
        drop(b);
        if review {
            f.change_birth();
            drop(f.start());
        }
        // 定義と参照は正しいまま、整合性検査だけが失敗する壊れ方。
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch(
            "PRAGMA ignore_check_constraints=ON; UPDATE meetings SET lifecycle='broken'",
        )
        .unwrap();
        drop(db);
        if !review {
            f.change_birth();
        }
        let config = std::fs::read(f.config.join(NAME)).unwrap();
        let contents = std::fs::read(&database).unwrap();
        let error = Bootstrap::open(&f.config, &f.data)
            .and_then(|b| b.open_storage().map(drop))
            .expect_err(&format!("review={review}"));
        assert!(
            error.contains("復旧対象DBの整合性検査に失敗しました"),
            "{error}"
        );
        assert_eq!(std::fs::read(f.config.join(NAME)).unwrap(), config);
        assert_eq!(std::fs::read(&database).unwrap(), contents);
    }
}

#[test]
fn a_database_changed_after_the_review_inspection_is_inspected_again_on_open() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let database = b.root().join("meetings.sqlite3");
    mon_storage::test_support::database::seed_revision_prune_attention(
        &s,
        &Uuid::new_v4().to_string(),
    );
    drop(s);
    drop(b);
    f.change_birth();
    drop(f.start());
    let before = mon_storage::test_support::rebinding_inspections();
    let b = Bootstrap::open(&f.config, &f.data).unwrap();
    // 写しの検査の後で書き換えられたら、開く接続でもう一度検査する。
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch("CREATE TABLE added(value); DROP TABLE added")
        .unwrap();
    drop(b.open_storage().unwrap());
    assert_eq!(
        mon_storage::test_support::rebinding_inspections() - before,
        2
    );
}

#[test]
fn pending_move_is_archived_without_activating_or_erasing_destination() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let target = f._temp.path().canonicalize().unwrap().join("target");
    mon_native::fs::private_directories(&target, false).unwrap();
    b.begin_move(
        &Uuid::new_v4().to_string(),
        &Uuid::new_v4().to_string(),
        &target,
        &"a".repeat(64),
        0,
    )
    .unwrap();
    std::fs::write(target.join("unknown"), b"retained destination").unwrap();
    drop(s);
    drop(b);
    f.change_birth();
    let saved = std::fs::read(f.config.join(NAME)).unwrap();
    let (b, s) = f.start();
    assert!(s.data_write_blocked());
    let recovery = b.recovery_view().unwrap().unwrap();
    assert!(recovery.reasons.iter().any(|s| s.contains("保存先移動")));
    assert_eq!(std::fs::read(recovery.record_path).unwrap(), saved);
    assert_eq!(
        std::fs::read(target.join("unknown")).unwrap(),
        b"retained destination"
    );
    assert_ne!(b.root(), target);
}

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn device_number_refresh_keeps_pending_move_intent() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let target = f._temp.path().canonicalize().unwrap().join("target");
    mon_native::fs::private_directories(&target, false).unwrap();
    b.begin_move(
        &Uuid::new_v4().to_string(),
        &Uuid::new_v4().to_string(),
        &target,
        &"a".repeat(64),
        0,
    )
    .unwrap();
    drop(s);
    drop(b);
    f.change_device();
    let saved: Document =
        serde_json::from_slice(&std::fs::read(f.config.join(NAME)).unwrap()).unwrap();
    let b = Bootstrap::open(&f.config, &f.data).unwrap();
    let record = b.read().unwrap().unwrap().record;
    assert!(record.recovery.is_none());
    assert_eq!(record.pending_move, saved.record.pending_move);
    assert_eq!(record.current, Root::metadata(b.root()).unwrap());
}

// 使うのはデバイス番号の変更を許す macOS のテストだけ。
#[cfg(unix)]
fn stale_journal(root: &Path, field: &str) {
    let db = rusqlite::Connection::open(root.join(".mon-scratch.sqlite3")).unwrap();
    let json: String = db
        .query_row("SELECT proof FROM metadata WHERE id=1", [], |r| r.get(0))
        .unwrap();
    let mut proof: serde_json::Value = serde_json::from_str(&json).unwrap();
    proof[field] = serde_json::json!(proof[field].as_u64().unwrap() + 100);
    let json = serde_json::to_string(&proof).unwrap();
    db.execute_batch("DROP TRIGGER metadata_fixed;").unwrap();
    db.execute(
        "UPDATE metadata SET proof=?1,hash=?2 WHERE id=1",
        rusqlite::params![json, hash(json.as_bytes())],
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER metadata_fixed BEFORE UPDATE ON metadata BEGIN SELECT RAISE(ABORT,'scratch root is immutable'); END;").unwrap();
}

#[cfg(unix)]
fn journal_device(root: &Path) -> u64 {
    let db = rusqlite::Connection::open(root.join(".mon-scratch.sqlite3")).unwrap();
    let (json, digest): (String, String) = db
        .query_row("SELECT proof,hash FROM metadata WHERE id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(digest, hash(json.as_bytes()));
    serde_json::from_str::<serde_json::Value>(&json).unwrap()["device"]
        .as_u64()
        .unwrap()
}

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn device_change_with_old_scratch_and_read_cache_devices_still_starts_normally() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let meeting = s.create_meeting("台帳の番号も変更").unwrap();
    let root = b.root().to_owned();
    drop(s);
    drop(b);
    drop(crate::storage::read_cache::Snapshot::create(&f.config).unwrap());
    let cache = f.config.join(".mon-read-cache");
    stale_journal(&root, "device");
    stale_journal(&cache, "device");
    f.change_device();
    let (b, s) = f.start();
    assert_eq!(s.list_meetings().unwrap(), vec![meeting]);
    assert!(!s.data_write_blocked());
    assert!(b.recovery_view().unwrap().is_none());
    for path in [&root, &cache] {
        assert_eq!(journal_device(path), directory(path).unwrap().dev());
    }
}

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn journal_inode_or_birth_change_selects_a_new_generation() {
    for (cache_only, field) in [(true, "inode"), (false, "birth_nanos")] {
        let f = Fixture::new();
        let (b, s) = f.start();
        let meeting = s.create_meeting("会議の媒体は変更なし").unwrap();
        let root = b.root().to_owned();
        drop(s);
        drop(b);
        drop(crate::storage::read_cache::Snapshot::create(&f.config).unwrap());
        stale_journal(
            if cache_only {
                f.config.join(".mon-read-cache")
            } else {
                root.clone()
            }
            .as_path(),
            field,
        );
        let (b, s) = f.start();
        assert_eq!(s.list_meetings().unwrap(), vec![meeting]);
        assert!(!s.data_write_blocked());
        assert_eq!(b.recovery_view().unwrap().unwrap().kind, "copy_restored");
    }
}

// デバイス番号の変更を許容するのは macOS だけ（mon_native::identity の matches_persistent_identity）
#[cfg(unix)]
#[test]
fn recovery_workspace_checks_device_and_birth_separately() {
    for field in ["device", "birth"] {
        let f = Fixture::new();
        let (b, s) = f.start();
        drop(s);
        drop(b);
        f.change_birth();
        let (b, s) = f.start();
        let retained = b.recovery_view().unwrap().unwrap().record_path;
        drop(s);
        drop(b);
        let path = f.config.join(NAME);
        let mut doc: Document = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let recovery = doc.record.recovery.as_mut().unwrap();
        recovery.kind = "device_changed".into();
        if field == "device" {
            recovery.workspace_identity.device += 100;
        } else {
            recovery.workspace_identity.birth_ns += 1;
        }
        doc.sha256 = hash(&serde_json::to_vec(&doc.record).unwrap());
        std::fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
        let (b, s) = f.start();
        assert!(!s.data_write_blocked());
        let view = b.recovery_view().unwrap().unwrap();
        if field == "device" {
            assert_eq!(view.kind, "device_changed");
            assert_eq!(view.record_path, retained);
            assert!(b.startup_recovery_view(&s).unwrap().is_none());
            let recovery = b.read().unwrap().unwrap().record.recovery.unwrap();
            assert_eq!(
                recovery.workspace_identity,
                Identity::read(&directory(retained.parent().unwrap()).unwrap()).unwrap()
            );
        } else {
            assert_eq!(view.kind, "copy_restored");
            assert_ne!(view.record_path, retained);
        }
        assert!(retained.exists());
    }
}

fn spawn_fixture(f: &Fixture, action: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bootstrap::recovery::tests::rebinding_subprocess_fixture",
            "--ignored",
            "--nocapture",
        ])
        .env("MON_REBINDING_CONFIG", &f.config)
        .env("MON_REBINDING_DATA", &f.data)
        .env("MON_REBINDING_ACTION", action)
        .env("MON_REBINDING_CHECKPOINT", action)
        .env("MON_REBINDING_RESUME_FILE", f._temp.path().join("resume"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}
fn wait_ready(child: &mut std::process::Child, expected: &str) {
    use std::io::{BufRead, BufReader};
    let out = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let expected = expected.to_owned();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            if line.unwrap().contains(&expected) {
                let _ = send.send(());
                return;
            }
        }
    });
    if receive
        .recv_timeout(std::time::Duration::from_secs(30))
        .is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        panic!("child did not reach checkpoint");
    }
}

#[test]
fn recovery_after_sigkill_preserves_uncheckpointed_wal_rows() {
    for action in ["wal_writer", "wal_shared_writer"] {
        let f = Fixture::new();
        let (b, s) = f.start();
        let root = b.root().to_owned();
        drop(s);
        drop(b);
        let mut child = spawn_fixture(&f, action);
        wait_ready(&mut child, "WAL_READY");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            std::fs::metadata(root.join("meetings.sqlite3-wal"))
                .unwrap()
                .len()
                > 0
        );
        f.change_device();
        let (_, s) = f.start();
        assert_eq!(s.list_meetings().unwrap()[0].title, "WAL内の会議");
        assert!(!s.data_write_blocked());
    }
}

#[test]
fn rebinding_publication_survives_sigkill_before_and_after_selection() {
    for point in ["before_publication", "after_publication"] {
        let f = Fixture::new();
        let (b, s) = f.start();
        let meeting = s.create_meeting("設定公開境界").unwrap();
        drop(s);
        drop(b);
        f.change_birth();
        let old = std::fs::read(f.config.join(NAME)).unwrap();
        let mut child = spawn_fixture(&f, point);
        wait_ready(&mut child, &format!("MON_REBINDING_READY={point}"));
        child.kill().unwrap();
        child.wait().unwrap();
        if point == "before_publication" {
            assert_eq!(std::fs::read(f.config.join(NAME)).unwrap(), old);
        }
        let (b, s) = f.start();
        assert_eq!(s.list_meetings().unwrap(), vec![meeting]);
        assert!(!s.data_write_blocked());
        assert_eq!(
            std::fs::read(b.recovery_view().unwrap().unwrap().record_path).unwrap(),
            old
        );
    }
}

#[test]
fn source_modified_after_snapshot_is_rejected_before_publication() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let root = b.root().to_owned();
    drop(s);
    drop(b);
    f.change_birth();
    let saved = std::fs::read(f.config.join(NAME)).unwrap();
    let mut child = spawn_fixture(&f, "before_publication");
    wait_ready(&mut child, "MON_REBINDING_READY=before_publication");
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("meetings.sqlite3"))
        .unwrap()
        .write_all(b"changed source")
        .unwrap();
    std::fs::write(f._temp.path().join("resume"), b"resume").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("復旧の検査中にDBまたはWALが変更"));
    assert_eq!(std::fs::read(f.config.join(NAME)).unwrap(), saved);
}

#[test]
#[ignore = "parent-owned startup and WAL crash fixture"]
fn rebinding_subprocess_fixture() {
    let config = PathBuf::from(std::env::var_os("MON_REBINDING_CONFIG").unwrap());
    let data = PathBuf::from(std::env::var_os("MON_REBINDING_DATA").unwrap());
    let b = Bootstrap::open(&config, &data).unwrap();
    if std::env::var("MON_REBINDING_ACTION").as_deref() == Ok("wal_shared_writer") {
        let db = rusqlite::Connection::open(b.root().join("meetings.sqlite3")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        db.execute("INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES(?1,'WAL内の会議','draft',1,1)", [Uuid::new_v4().to_string()]).unwrap();
        println!("WAL_READY");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
    let s = b.open_storage().unwrap();
    if std::env::var("MON_REBINDING_ACTION").as_deref() == Ok("wal_writer") {
        mon_storage::test_support::database::disable_wal_autocheckpoint(&s);
        s.create_meeting("WAL内の会議").unwrap();
        println!("WAL_READY");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn completed_deletion_stays_completed_after_copy_without_fencing_normal_use() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let deleted = s.create_meeting("削除済み").unwrap();
    let kept = s.create_meeting("残す会議").unwrap();
    let analysis = mon_admission::Admission::default();
    let lease = analysis
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    let mut prepared = crate::storage::deletion::operations::Prepared::fresh_directory(
        &s,
        &deleted.id,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    let preview = prepared.preview();
    let receipt = prepared
        .execute(
            &s,
            &lease,
            &preview.confirmation_id,
            false,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.deleted);
    drop(prepared);
    drop(lease);
    let root = b.root().to_owned();
    drop(s);
    drop(b);
    let old = f.data.join("before-copy");
    std::fs::rename(&root, &old).unwrap();
    copy_tree(&old, &root);
    let (b, s) = f.start();
    assert_eq!(s.list_meetings().unwrap(), vec![kept]);
    assert!(!s.data_write_blocked());
    assert!(
        !b.recovery_view_for_storage(&s)
            .unwrap()
            .unwrap()
            .review_required
    );
}
