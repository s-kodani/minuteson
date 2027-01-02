//! Owned synthetic audio and temporary SQLite only.
use super::*;
use crate::{analysis_worker::AnalysisController, storage::deletion::audio};
use rusqlite::config::DbConfig;

struct Fixture {
    storage: Storage,
    audio: PathBuf,
    operation: String,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    _base: tempfile::TempDir,
}
impl Fixture {
    #[cfg(feature = "test-support")]
    fn new(completed: bool) -> Self {
        let base = tempfile::tempdir().unwrap();
        let storage = Storage::open(base.path().join("root")).unwrap();
        let meeting = storage
            .create_meeting("SYNTHETIC PRIVATE TITLE")
            .unwrap()
            .id;
        let directory = storage.root().join("meetings").join(&meeting);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("audio.flac");
        std::fs::write(&path, b"SYNTHETIC AUDIO BODY").unwrap();
        storage
            .register_ready_meeting_asset(
                &meeting,
                &mon_native::test_support::slash(path.strip_prefix(storage.root()).unwrap()),
                "audio/flac",
            )
            .unwrap();
        std::fs::write(directory.join("retained.md"), b"SYNTHETIC PRIVATE TEXT").unwrap();
        let lease = AnalysisController::default()
            .begin_data_maintenance(false, false, crate::storage::test_support::never_cancelled)
            .unwrap();
        let operation = uuid::Uuid::new_v4().to_string();
        audio::intent::prepare(
            &storage,
            &operation,
            &audio::Census::capture(
                &storage,
                &meeting,
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap(),
            audio::intent::Policy {
                include_unregistered_audio: true,
                retain_unclassified: true,
            },
            &lease,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        if completed {
            audio::intent::removal::start(
                &storage,
                &operation,
                &lease,
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
            audio::intent::removal::run(
                &storage,
                &operation,
                &lease,
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
            audio::intent::removal::completion::finish(
                &storage,
                &operation,
                &lease,
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
        } else {
            audio::intent::keep_unstarted(
                &storage,
                &operation,
                &lease,
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
        }
        Self {
            _base: base,
            storage,
            audio: path,
            operation,
        }
    }
}
fn capture(storage: &Storage) -> Source {
    let snapshot = storage
        .prepare_relocation_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    Source::capture(
        storage,
        &snapshot,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
    .unwrap()
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn deletion_relocation_immutable_stamp_retains_consent_and_target_but_not_typed_progress_or_fk(
) {
    let f = Fixture::new(true);
    let db = f.storage.connection.lock().unwrap();
    let row = db.query_row("SELECT rowid,id,meeting_id,kind,state,restore_batch_id,target_manifest_json,target_hash,consent_at,progress_json,error_code,created_at,updated_at FROM maintenance_operations WHERE id=?1", [&f.operation], operation_row).unwrap();
    let expected = immutable_hash(&row).unwrap();
    for field in [
        "rowid", "id", "kind", "restore", "target", "sha", "consent", "created",
    ] {
        let mut changed = row.clone();
        match field {
            "rowid" => changed.0 += 1,
            "id" => changed.1 = uuid::Uuid::new_v4().to_string(),
            "kind" => changed.3 = "delete_meeting".into(),
            "restore" => changed.5 = Some(uuid::Uuid::new_v4().to_string()),
            "target" => changed.6.push(' '),
            "sha" => changed.7 = "0".repeat(64),
            "consent" => changed.8 = None,
            "created" => changed.11 += 1,
            _ => unreachable!(),
        }
        assert_ne!(immutable_hash(&changed).unwrap(), expected, "{field}");
    }
    let mut changed = row.clone();
    changed.2 = None;
    changed.9 = "{}".into();
    changed.10 = Some("typed inspection still required".into());
    changed.12 += 1;
    assert_eq!(immutable_hash(&changed).unwrap(), expected);
    assert_ne!(row_hash(&changed).unwrap(), row_hash(&row).unwrap());
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn deletion_relocation_row_and_path_hashes_bind_nulls_consent_and_logical_proof_names(
) {
    let f = Fixture::new(false);
    let source = capture(&f.storage);
    let db = f.storage.connection.lock().unwrap();
    let a = paths(
        &db,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert_eq!(
        a,
        (
            source.records[0].path_count,
            source.records[0].paths_hash.clone()
        )
    );
    let header: String = db
        .query_row(
            "SELECT target_manifest_json FROM maintenance_operations WHERE id=?1",
            [&f.operation],
            |r| r.get(0),
        )
        .unwrap();
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .unwrap();
    db.execute("UPDATE maintenance_paths SET relative_path='audio-deletion-proof/z00000' WHERE operation_id=?1 AND relative_path='audio-deletion-proof/000000'", [&f.operation]).unwrap();
    let changed = paths(
        &db,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert_eq!(changed.0, a.0);
    assert_ne!(changed.1, a.1);
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, true)
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT target_manifest_json FROM maintenance_operations WHERE id=?1",
            [&f.operation],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        header
    );
    drop(db);
    let snapshot = f
        .storage
        .prepare_relocation_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    assert!(Source::capture(
        &f.storage,
        &snapshot,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    let mut none = Sha256::new();
    let mut empty = Sha256::new();
    frame(&mut none, &Option::<i64>::None).unwrap();
    frame(&mut empty, &Some(0_i64)).unwrap();
    assert_ne!(none.finalize(), empty.finalize());
    assert_eq!(std::fs::read(&f.audio).unwrap(), b"SYNTHETIC AUDIO BODY");
}
