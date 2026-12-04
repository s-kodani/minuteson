use super::*;

struct TestInspection {
    db: InspectionDatabase,
    _config: tempfile::TempDir,
}
impl std::ops::Deref for TestInspection {
    type Target = InspectionDatabase;
    fn deref(&self) -> &InspectionDatabase {
        &self.db
    }
}
impl TestInspection {
    fn finish(self) -> Result<tempfile::TempDir, String> {
        self.db.finish()?;
        Ok(self._config)
    }
}
fn inspect(anchor: &fs::RootAnchor, path: &Path) -> Result<TestInspection, String> {
    let config = tempfile::tempdir().map_err(|e| e.to_string())?;
    let parent = config.path().canonicalize().map_err(|e| e.to_string())?;
    let db = inspection_database(anchor, path, &|| {
        crate::storage::read_cache::Snapshot::create(&parent)
    })?;
    Ok(TestInspection {
        db,
        _config: config,
    })
}

fn anchor(path: &Path) -> fs::RootAnchor {
    let mut anchor = fs::RootAnchor::bind(fs::RootAnchor::directory(path).unwrap()).unwrap();
    anchor.seal_controls().unwrap();
    anchor
}
fn files(path: &Path) -> Vec<Option<Vec<u8>>> {
    [
        "meetings.sqlite3",
        "meetings.sqlite3-wal",
        "meetings.sqlite3-shm",
        "meetings.sqlite3-journal",
    ]
    .iter()
    .map(|n| match std::fs::read(path.join(n)) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("{e}"),
    })
    .collect()
}
#[test]
fn deletion_startup_admission_requires_current_immutable_hash_and_rejects_old_shape() {
    use crate::{
        analysis_worker::AnalysisController, storage::deletion::operations, storage::Storage,
    };
    let base = tempfile::tempdir().unwrap();
    let storage = Storage::open(base.path().join("root")).unwrap();
    let meeting = storage.create_meeting("SYNTHETIC CURRENT RECEIPT").unwrap();
    let mut deletion = operations::Prepared::fresh(
        &storage,
        &meeting.id,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let lease = AnalysisController::default()
        .begin_data_maintenance(false, false, &crate::storage::test_support::never_cancelled)
        .unwrap();
    deletion
        .execute(
            &storage,
            &lease,
            &deletion.preview().confirmation_id,
            true,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    drop(lease);
    let snapshot = storage
        .prepare_relocation_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    let source = Source::capture(
        &storage,
        &snapshot,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
    .unwrap();
    let current: SourceFacts =
        serde_json::from_value(serde_json::to_value(&source).unwrap()).unwrap();
    drop(snapshot);
    let db = storage.connection.lock().unwrap();
    records(&db, &current).unwrap();
    let mut old_label = serde_json::to_value(&source).unwrap();
    old_label["records"][0]["validation"] = "legacyDatabaseOnly".into();
    let old_label: SourceFacts = serde_json::from_value(old_label).unwrap();
    assert!(!record_valid(&old_label.records[0], old_label.version));
    assert!(records(&db, &old_label).is_err());
    for version in [0, 1, 2, 3, 5] {
        let mut unsupported = serde_json::to_value(&source).unwrap();
        unsupported["version"] = version.into();
        let unsupported: SourceFacts = serde_json::from_value(unsupported).unwrap();
        assert!(records(&db, &unsupported).is_err());
    }
    for replacement in [None, Some(serde_json::Value::Null)] {
        let mut missing = serde_json::to_value(&source).unwrap();
        let record = missing["records"][0].as_object_mut().unwrap();
        if let Some(value) = replacement {
            record.insert("immutableHash".into(), value);
        } else {
            record.remove("immutableHash");
        }
        assert!(serde_json::from_value::<SourceFacts>(missing).is_err());
    }
    for hash in ["invalid".to_owned(), "0".repeat(64)] {
        let mut altered = serde_json::to_value(&source).unwrap();
        altered["records"][0]["immutableHash"] = hash.into();
        let altered: SourceFacts = serde_json::from_value(altered).unwrap();
        assert!(records(&db, &altered).is_err());
    }
    db.execute(
        "UPDATE maintenance_operations SET updated_at=updated_at+1 WHERE id=?1",
        [&current.records[0].operation_id],
    )
    .unwrap();
    records(&db, &current).unwrap();
    // The current DB also prevents consent mutation before the reader is
    // reached; do not disable its trigger to make a legacy fixture pass.
    assert!(db
        .execute(
            "UPDATE maintenance_operations SET consent_at=consent_at+1 WHERE id=?1",
            [&current.records[0].operation_id],
        )
        .is_err());
    records(&db, &current).unwrap();
}
#[test]
fn deletion_startup_admission_checkpointed_wal_mode_and_uri_characters_create_no_controls() {
    let base = tempfile::tempdir().unwrap();
    let path = base.path().join("owned ? # 日本語 %");
    std::fs::create_dir(&path).unwrap();
    let path = path.canonicalize().unwrap();
    let db = Connection::open(path.join("meetings.sqlite3")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE synthetic(value TEXT); INSERT INTO synthetic VALUES('checkpointed');").unwrap();
    drop(db);
    let before = files(&path);
    assert!(before[1..].iter().all(Option::is_none));
    let a = anchor(&path);
    let read = inspect(&a, &path).unwrap();
    assert_eq!(
        read.query_row("SELECT value FROM synthetic", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "checkpointed"
    );
    assert!(read
        .execute("INSERT INTO synthetic VALUES('NEVER WRITE')", [])
        .is_err());
    drop(read);
    a.verify().unwrap();
    assert_eq!(files(&path), before);
}

fn crashed_wal(path: &Path) {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "storage::deletion::relocation::receiver::startup_admission::tests::deletion_startup_admission_wal_child", "--ignored", "--nocapture"])
            .env("MON_SYNTHETIC_STARTUP_WAL_ROOT", path).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn deletion_startup_admission_crashed_wal_committed_frames_are_read_without_control_mutation() {
    for shm in [false, true] {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().canonicalize().unwrap();
        crashed_wal(&path);
        if !shm {
            std::fs::rename(path.join("meetings.sqlite3-shm"), path.join("retained.shm")).unwrap();
        }
        let before = files(&path);
        assert!(before[1].as_ref().is_some_and(|b| b.len() > 32));
        assert_eq!(before[2].is_some(), shm);
        let a = anchor(&path);
        let read = inspect(&a, &path).unwrap();
        let temporary = read.snapshot.as_ref().map(|s| s.path().to_owned());
        assert_eq!(temporary.is_some(), !shm);
        if let Some(temporary) = &temporary {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(temporary).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(temporary.join("meetings.sqlite3"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        assert_eq!(
            read.query_row("SELECT value FROM synthetic", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "committed in WAL only"
        );
        assert!(read
            .execute("INSERT INTO synthetic VALUES('NEVER WRITE')", [])
            .is_err());
        let _config = read.finish().unwrap();
        if let Some(temporary) = temporary {
            assert!(!temporary.exists());
        }
        a.verify().unwrap();
        assert_eq!(files(&path), before);
    }
}

#[test]
fn read_cache_sigkill_during_owned_wal_copy_reopens_bootstrap_and_preserves_source_and_meeting() {
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    for checkpoint in [
        "database_registered",
        "database_chunk",
        "wal_copied",
        "index_registered",
        "index_read",
    ] {
        let config_temp = tempfile::tempdir().unwrap();
        let legacy = tempfile::tempdir().unwrap();
        let config = config_temp.path().canonicalize().unwrap();
        let legacy_path = legacy.path().canonicalize().unwrap();
        let bootstrap = crate::bootstrap::Bootstrap::open(&config, &legacy_path).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        let meeting = storage
            .create_meeting("SYNTHETIC RETAINED MEETING")
            .unwrap();
        let source = storage.root.clone();
        drop(storage);
        drop(bootstrap);
        let db = Connection::open(source.join("meetings.sqlite3")).unwrap();
        db.execute_batch("CREATE TABLE retained_payload(data BLOB); INSERT INTO retained_payload VALUES(zeroblob(196608));").unwrap();
        drop(db);
        crashed_wal(&source);
        std::fs::rename(
            source.join("meetings.sqlite3-shm"),
            source.join("retained.shm"),
        )
        .unwrap();
        let original = files(&source);
        let retained = std::fs::read(source.join("retained.shm")).unwrap();
        let ready = config.join("synthetic-read-ready");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "storage::deletion::relocation::receiver::startup_admission::tests::read_cache_sigkill_copy_child", "--ignored", "--nocapture"])
                .env("MON_SYNTHETIC_READ_COPY_CONFIG", &config)
                .env("MON_SYNTHETIC_READ_COPY_LEGACY", &legacy_path)
                .env("MON_SYNTHETIC_READ_COPY_SOURCE", &source)
                .env("MON_SYNTHETIC_READ_COPY_READY", &ready)
                .env("MON_SYNTHETIC_READ_COPY_CHECKPOINT", checkpoint)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::inherit())
                .spawn().unwrap();
        let mut child = Child(child);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready.exists() {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "child ended before {checkpoint}"
            );
            assert!(Instant::now() < deadline, "checkpoint timeout {checkpoint}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let snapshot = PathBuf::from(std::fs::read_to_string(&ready).unwrap());
        assert_eq!(
            snapshot.parent(),
            Some(config.join(".mon-read-cache").as_path())
        );
        assert!(snapshot
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".mon-stage-"));
        let copied = std::fs::metadata(snapshot.join("meetings.sqlite3"))
            .unwrap()
            .len();
        match checkpoint {
            "database_registered" => assert_eq!(copied, 0),
            "database_chunk" => {
                assert_eq!(copied, 65536);
                assert!(copied < original[0].as_ref().unwrap().len() as u64);
            }
            _ => assert_eq!(copied, original[0].as_ref().unwrap().len() as u64),
        }
        child.0.kill().unwrap();
        assert_eq!(child.0.wait().unwrap().signal(), Some(9));
        assert_eq!(
            files(&source),
            original,
            "inspection must not write source at {checkpoint}"
        );
        assert_eq!(
            std::fs::read(source.join("retained.shm")).unwrap(),
            retained
        );
        let bootstrap = crate::bootstrap::Bootstrap::open(&config, &legacy_path).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        assert!(
            !snapshot.exists(),
            "owned abandoned copy survived {checkpoint}"
        );
        assert_eq!(
            storage.get_meeting(&meeting.id).unwrap().unwrap().title,
            "SYNTHETIC RETAINED MEETING"
        );
        assert_eq!(
            std::fs::read(source.join("retained.shm")).unwrap(),
            retained
        );
        let db = storage.connection.lock().unwrap();
        assert_eq!(
            db.query_row("SELECT value FROM synthetic", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "committed in WAL only"
        );
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }
}

#[test]
fn read_copy_ready_marker_is_complete_at_publication_and_never_overwrites_existing_material() {
    let base = tempfile::tempdir().unwrap();
    let marker = base.path().join("ready");
    let snapshot = base.path().join(".mon-read-cache/.mon-stage-synthetic");
    publish_read_copy_ready(&marker, &snapshot, || {
        assert!(
            !marker.exists(),
            "ready must not appear before the path is fully written"
        );
    })
    .unwrap();
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        snapshot.as_os_str().as_encoded_bytes()
    );
    let other = base.path().join("different-snapshot");
    assert!(publish_read_copy_ready(&marker, &other, || {}).is_err());
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        snapshot.as_os_str().as_encoded_bytes()
    );
    assert_eq!(std::fs::read_dir(base.path()).unwrap().count(), 1);
}

#[test]
#[ignore = "child process only; owned synthetic read-copy checkpoint required"]
fn read_cache_sigkill_copy_child() {
    let env_path = |name| PathBuf::from(std::env::var_os(name).expect("owned synthetic path"));
    let config = env_path("MON_SYNTHETIC_READ_COPY_CONFIG");
    let legacy = env_path("MON_SYNTHETIC_READ_COPY_LEGACY");
    let source = env_path("MON_SYNTHETIC_READ_COPY_SOURCE");
    let bootstrap = crate::bootstrap::Bootstrap::open(&config, &legacy).unwrap();
    bootstrap.view().unwrap();
    let a = anchor(&source);
    let read = inspection_database(&a, &source, &|| {
        crate::storage::read_cache::Snapshot::create(&config)
    })
    .unwrap();
    assert_eq!(
        read.query_row("SELECT value FROM synthetic", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "committed in WAL only"
    );
    read_copy_checkpoint("index_read", read.snapshot.as_ref().unwrap().path());
    panic!("requested checkpoint did not hold the child");
}

#[test]
fn deletion_startup_admission_orphan_index_or_rollback_journal_refuses_without_recovery_writes() {
    for kind in ["wal", "rollback"] {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().canonicalize().unwrap();
        crashed_wal(&path);
        if kind == "rollback" {
            std::fs::write(
                path.join("meetings.sqlite3-journal"),
                b"DO NOT RECOVER OR DELETE",
            )
            .unwrap();
        } else {
            let name = format!("meetings.sqlite3-{kind}");
            std::fs::rename(path.join(&name), path.join(format!("{name}.retained"))).unwrap();
        }
        let before = files(&path);
        let a = anchor(&path);
        assert!(inspect(&a, &path).is_err(), "{kind}");
        a.verify().unwrap();
        assert_eq!(files(&path), before);
    }
}

#[test]
fn deletion_startup_admission_control_appearance_after_anchor_is_not_adopted() {
    let base = tempfile::tempdir().unwrap();
    let path = base.path().canonicalize().unwrap();
    let db = Connection::open(path.join("meetings.sqlite3")).unwrap();
    db.execute_batch("CREATE TABLE synthetic(value TEXT);")
        .unwrap();
    drop(db);
    let a = anchor(&path);
    std::fs::write(path.join("meetings.sqlite3-wal"), b"UNOWNED DO NOT DELETE").unwrap();
    let before = files(&path);
    assert!(inspect(&a, &path).is_err());
    assert_eq!(files(&path), before);
}

#[test]
fn deletion_startup_admission_file_content_change_during_read_is_rejected_without_repair() {
    for name in [
        "meetings.sqlite3",
        "meetings.sqlite3-wal",
        "meetings.sqlite3-shm",
    ] {
        for shm in [false, true] {
            if !shm && name == "meetings.sqlite3-shm" {
                continue;
            }
            let base = tempfile::tempdir().unwrap();
            let path = base.path().canonicalize().unwrap();
            crashed_wal(&path);
            if !shm {
                std::fs::rename(path.join("meetings.sqlite3-shm"), path.join("retained.shm"))
                    .unwrap();
            }
            let a = anchor(&path);
            let read = inspect(&a, &path).unwrap();
            read.query_row("SELECT value FROM synthetic", [], |r| r.get::<_, String>(0))
                .unwrap();
            let file = path.join(name);
            let mut changed = std::fs::read(&file).unwrap();
            changed.push(0);
            std::fs::write(&file, &changed).unwrap();
            assert!(read.verify().is_err(), "{name}");
            assert_eq!(std::fs::read(&file).unwrap(), changed);
        }
    }
}

#[test]
#[ignore = "child process only; synthetic WAL fixture handoff required"]
fn deletion_startup_admission_wal_child() {
    let path = std::env::var_os("MON_SYNTHETIC_STARTUP_WAL_ROOT").expect("owned synthetic root");
    let db = Connection::open(PathBuf::from(path).join("meetings.sqlite3")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE synthetic(value TEXT); INSERT INTO synthetic VALUES('committed in WAL only');").unwrap();
    // Bypass connection Drop, leaving the committed WAL and index in place.
    std::process::exit(0);
}
