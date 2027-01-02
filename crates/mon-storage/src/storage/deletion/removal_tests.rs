use super::*;
#[cfg(test)]
use std::cell::Cell;
use std::path::PathBuf;

struct Fixture {
    storage: Storage,
    meeting: String,
    other: String,
    file: PathBuf,
    other_file: PathBuf,
    external: PathBuf,
    operation: String,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    base: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::at(tempfile::tempdir().unwrap())
    }
    fn at(base: tempfile::TempDir) -> Self {
        let storage = Storage::open(base.path().join("root")).unwrap();
        let meeting = storage
            .create_meeting("TARGET DB IS KEPT UNTIL ROW PHASE")
            .unwrap()
            .id;
        let other = storage.create_meeting("KEEP OTHER").unwrap().id;
        let file = storage
            .root()
            .join(format!("meetings/{meeting}/audio/source.flac"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"PRIVATE SOURCE").unwrap();
        storage
            .register_ready_meeting_asset(
                &meeting,
                &mon_native::test_support::slash(file.strip_prefix(storage.root()).unwrap()),
                "audio/flac",
            )
            .unwrap();
        let other_file = storage
            .root()
            .join(format!("meetings/{other}/audio/source.flac"));
        std::fs::create_dir_all(other_file.parent().unwrap()).unwrap();
        std::fs::write(&other_file, b"KEEP OTHER AUDIO").unwrap();
        let external = base.path().join("external.md");
        std::fs::write(&external, b"KEEP EXTERNAL EXPORT").unwrap();
        let model = base.path().join("models/model.gguf");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(model, b"KEEP MODEL").unwrap();
        Self {
            base,
            storage,
            meeting,
            other,
            file,
            other_file,
            external,
            operation: uuid::Uuid::new_v4().to_string(),
        }
    }
    fn prepared(&self, include: bool) -> (Prepared, Reviewed) {
        let census = Census::capture(
            &self.storage,
            &self.meeting,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        let review = Reviewed::confirm(&census, include).unwrap();
        let prepared = intent::prepare(
            &self.storage,
            &self.operation,
            &census,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        (prepared, review)
    }
    fn begin(&self, include: bool) -> Receipt {
        let (p, v) = self.prepared(include);
        start(
            &self.storage,
            &p,
            &v,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap()
    }
    fn unaffected(&self) {
        assert_eq!(
            std::fs::read(self.base.path().join("models/model.gguf")).unwrap(),
            b"KEEP MODEL"
        );
        assert_eq!(
            std::fs::read(&self.other_file).unwrap(),
            b"KEEP OTHER AUDIO"
        );
        assert_eq!(
            std::fs::read(&self.external).unwrap(),
            b"KEEP EXTERNAL EXPORT"
        );
        assert!(self.storage.get_meeting(&self.other).unwrap().is_some());
        assert!(self.storage.get_meeting(&self.meeting).unwrap().is_some());
        assert!(self.storage.data_write_blocked());
    }
}
#[test]
fn file_removal_erases_fixed_tree_replays_and_refuses_recreated_content() {
    let f = Fixture::new();
    let mut receipt = f.begin(false);
    let db = f.storage.connection.lock().unwrap();
    let original:(String,String,i64,i64)=db.query_row("SELECT target_manifest_json,target_hash,consent_at,(SELECT count(*) FROM maintenance_paths WHERE operation_id=?1) FROM maintenance_operations WHERE id=?1",params![f.operation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    drop(db);
    run(
        &f.storage,
        &mut receipt,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(receipt.removed());
    assert!(!f
        .storage
        .root()
        .join(format!("meetings/{}", f.meeting))
        .exists());
    let db = f.storage.connection.lock().unwrap();
    let after:(String,String,i64,i64)=db.query_row("SELECT target_manifest_json,target_hash,consent_at,(SELECT count(*) FROM maintenance_paths WHERE operation_id=?1) FROM maintenance_operations WHERE id=?1",params![f.operation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(original, after);
    drop(db);
    let mut replay = read(
        &f.storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    run(
        &f.storage,
        &mut replay,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    f.unaffected();
    // Reuse the completed receipt rather than repeat the same deletion setup.
    std::fs::create_dir_all(f.file.parent().unwrap()).unwrap();
    std::fs::write(&f.file, b"KEEP RECREATED").unwrap();
    assert!(run(
        &f.storage,
        &mut receipt,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"KEEP RECREATED");
    f.unaffected();
}
#[test]
fn file_removal_retains_missing_registered_observations_without_adopting_new_files() {
    let f = Fixture::new();
    std::fs::remove_file(&f.file).unwrap();
    let mut r = f.begin(false);
    run(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(r.removed());
    f.unaffected();
}
#[test]
fn file_removal_empty_draft_completes_without_creating_a_meeting_folder() {
    let base = tempfile::tempdir().unwrap();
    let storage = Storage::open(base.path().join("root")).unwrap();
    let meeting = storage.create_meeting("DRAFT").unwrap();
    let census = Census::capture(
        &storage,
        &meeting.id,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let v = Reviewed::confirm(&census, false).unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    let p = intent::prepare(
        &storage,
        &operation,
        &census,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let mut r = start(
        &storage,
        &p,
        &v,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    run(
        &storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(r.removed());
    assert!(!storage.root().join("meetings").exists());
    assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
}
#[test]
fn file_removal_unregistered_objects_require_explicit_review_not_producer_hints() {
    let f = Fixture::new();
    let session = uuid::Uuid::new_v4().to_string();
    let db = f.storage.connection.lock().unwrap();
    db.execute(
        "UPDATE meetings SET source_type='recording' WHERE id=?1",
        params![f.meeting],
    )
    .unwrap();
    db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES(?1,?2,'interrupted','system','{}',?1,1,1)",params![session,f.meeting]).unwrap();
    drop(db);
    let hinted = f
        .storage
        .root()
        .join(format!("meetings/{}/audio/{session}/system.caf", f.meeting));
    std::fs::create_dir_all(hinted.parent().unwrap()).unwrap();
    std::fs::write(&hinted, b"UNREGISTERED RECORDING").unwrap();
    let registered = hinted.parent().unwrap().join("microphone.caf");
    std::fs::write(&registered, b"REGISTERED HINTED SOURCE").unwrap();
    f.storage
        .register_ready_meeting_asset(
            &f.meeting,
            &mon_native::test_support::slash(registered.strip_prefix(f.storage.root()).unwrap()),
            "audio/caf",
        )
        .unwrap();
    let unknown = f.file.parent().unwrap().join("unknown.txt");
    std::fs::write(&unknown, b"EXPLICITLY REVIEWED UNKNOWN").unwrap();
    let census = Census::capture(
        &f.storage,
        &f.meeting,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(census
        .manifest()
        .entries
        .iter()
        .any(|e| e.stage_hint.as_deref() == Some("recording")));
    assert!(Reviewed::confirm(&census, false).is_err());
    let v = Reviewed::confirm(&census, true).unwrap();
    let p = intent::prepare(
        &f.storage,
        &f.operation,
        &census,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let mut r = start(
        &f.storage,
        &p,
        &v,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    run(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(!unknown.exists());
    assert!(!hinted.exists());
    f.unaffected();
}
#[test]
fn file_removal_refuses_changed_review_or_live_files_before_start() {
    let f = Fixture::new();
    let (p, v) = f.prepared(false);
    let foreign = Fixture::new();
    let other_census = Census::capture(
        &foreign.storage,
        &foreign.meeting,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let other_review = Reviewed::confirm(&other_census, false).unwrap();
    assert!(start(
        &f.storage,
        &p,
        &other_review,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
    std::fs::write(&f.file, b"CHANGED BEFORE START").unwrap();
    assert!(start(
        &f.storage,
        &p,
        &v,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"CHANGED BEFORE START");
    f.unaffected();
}
#[test]
fn file_removal_refuses_changes_after_start_before_any_mutation() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    std::fs::write(&f.file, b"CHANGED AFTER START").unwrap();
    assert!(run(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(r.progress.next, 0);
    assert_eq!(std::fs::read(&f.file).unwrap(), b"CHANGED AFTER START");
    f.unaffected();
}
#[test]
fn file_removal_refuses_another_pending_operation_before_resuming_file_io() {
    for state in ["prepared", "installing", "cleanup", "attention"] {
        let f = Fixture::new();
        let mut receipt = f.begin(false);
        let mut db = f.storage.connection.lock().unwrap();
        let writer = super::super::fence::write_removal(
            &f.storage,
            &mut db,
            &receipt,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        let conn = writer.connection();
        conn.execute(
            "INSERT INTO maintenance_operations(id,meeting_id,kind,state,target_manifest_json,target_hash,progress_json,created_at,updated_at) VALUES(?1,?2,'delete_assets',?3,'{}',?4,'{}',1,1)",
            params![uuid::Uuid::new_v4().to_string(), f.other, state, "0".repeat(64)],
        )
        .unwrap();
        drop(writer);
        drop(db);
        assert!(run(
            &f.storage,
            &mut receipt,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
        assert_eq!(receipt.progress.next, 0);
        assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
        f.unaffected();
    }
}
#[test]
fn file_removal_cancel_at_each_durable_boundary_cold_reopens_and_finishes_remaining_only() {
    for phase in ["armed", "renamed", "staged", "unlinked", "advanced"] {
        let f = Fixture::new();
        let mut r = f.begin(false);
        let stop = Cell::new(false);
        assert!(run_observed(&f.storage, &mut r, &|| stop.get(), &|p| {
            if p == phase {
                stop.set(true);
            }
        })
        .is_err());
        assert!(!r.removed());
        let root = f.storage.root().to_owned();
        let operation = f.operation.clone();
        let other_file = f.other_file.clone();
        let external = f.external.clone();
        drop(f.storage);
        let storage = Storage::open(root).unwrap();
        let target = storage.get_meeting(&f.meeting).unwrap().unwrap();
        let other = storage.get_meeting(&f.other).unwrap().unwrap();
        let assert_target_protected = || {
            assert!(
                storage
                    .rename_meeting(&target.id, "TARGET RENAME", target.lock_version)
                    .is_err(),
                "{phase}"
            );
            assert!(storage.require_global_data_writable().is_err(), "{phase}");
        };
        assert_target_protected();
        let mut saved = read(
            &storage,
            &operation,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        run(
            &storage,
            &mut saved,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        assert!(saved.removed());
        assert_target_protected();
        assert!(!storage.data_write_blocked(), "{phase}");
        storage
            .rename_meeting(&other.id, "UNRELATED RENAME", other.lock_version)
            .unwrap();
        assert_eq!(std::fs::read(other_file).unwrap(), b"KEEP OTHER AUDIO");
        assert_eq!(std::fs::read(external).unwrap(), b"KEEP EXTERNAL EXPORT");
    }
}
#[test]
fn file_removal_cancellation_after_rename_retains_staged_source_instead_of_false_restore() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let stop = Cell::new(false);
    assert!(run_observed(&f.storage, &mut r, &|| stop.get(), &|p| {
        if p == "renamed" {
            stop.set(true);
        }
    })
    .is_err());
    assert!(!f.file.exists());
    let staged = f.file.parent().unwrap().join(r.reserved());
    assert_eq!(std::fs::read(&staged).unwrap(), b"PRIVATE SOURCE");
    assert!(r.progress.pending.as_ref().unwrap().staged.is_none());
    let mut saved = read(
        &f.storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    run(
        &f.storage,
        &mut saved,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(saved.removed());
    f.unaffected();
}
#[test]
fn file_removal_preserves_unknown_added_during_partial_removal() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let unknown = f.file.parent().unwrap().join("new.txt");
    let added = Cell::new(false);
    assert!(run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|p| {
            if p == "advanced" && !added.replace(true) {
                std::fs::write(&unknown, b"KEEP NEW UNKNOWN").unwrap();
            }
        }
    )
    .is_err());
    assert!(!r.removed());
    assert!(!f.file.exists());
    assert_eq!(std::fs::read(&unknown).unwrap(), b"KEEP NEW UNKNOWN");
    let mut saved = read(
        &f.storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(run(
        &f.storage,
        &mut saved,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    f.unaffected();
}

#[test]
fn file_removal_reserved_collision_never_overwrites_observed_data() {
    let f = Fixture::new();
    let reserved = f
        .file
        .parent()
        .unwrap()
        .join(format!(".mon-delete-{}-0", f.operation));
    std::fs::write(&reserved, b"KEEP COLLISION").unwrap();
    let (p, v) = f.prepared(true);
    assert!(start(
        &f.storage,
        &p,
        &v,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(reserved).unwrap(), b"KEEP COLLISION");
    assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
    f.unaffected();
}
#[test]
fn file_removal_source_name_race_moves_back_wrong_object_without_deleting_it() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let saved = f.base.path().join("kept-original.flac");
    let raced = Cell::new(false);
    assert!(run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|p| {
            if p == "beforeRename" && !raced.replace(true) {
                std::fs::rename(&f.file, &saved).unwrap();
                std::fs::write(&f.file, b"KEEP WRONG OBJECT").unwrap();
            }
        }
    )
    .is_err());
    assert_eq!(std::fs::read(saved).unwrap(), b"PRIVATE SOURCE");
    assert_eq!(std::fs::read(&f.file).unwrap(), b"KEEP WRONG OBJECT");
    assert!(!r.removed());
    f.unaffected();
}
#[test]
fn file_removal_changed_reserved_object_before_unlink_is_retained() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let reserved = f.file.parent().unwrap().join(r.reserved());
    let saved = f.base.path().join("kept-staged.flac");
    let raced = Cell::new(false);
    assert!(run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|p| {
            if p == "beforeUnlink" && !raced.replace(true) {
                std::fs::rename(&reserved, &saved).unwrap();
                std::fs::write(&reserved, b"KEEP WRONG RESERVED").unwrap();
            }
        }
    )
    .is_err());
    assert_eq!(std::fs::read(saved).unwrap(), b"PRIVATE SOURCE");
    assert_eq!(std::fs::read(reserved).unwrap(), b"KEEP WRONG RESERVED");
    assert!(r.progress.pending.as_ref().unwrap().staged.is_some());
    f.unaffected();
}
#[test]
fn file_removal_late_links_hardlinks_and_fifo_are_not_followed_or_removed() {
    let kinds: &[&str] = if cfg!(unix) {
        &["symlink", "hardlink", "fifo"]
    } else {
        &["symlink", "hardlink"]
    };
    for &kind in kinds {
        let f = Fixture::new();
        let mut r = f.begin(false);
        let saved = f.base.path().join("keep-source.flac");
        std::fs::rename(&f.file, &saved).unwrap();
        match kind {
            "symlink" => {
                if !mon_native::test_support::symlink(&f.external, &f.file) {
                    continue;
                }
            }
            "hardlink" => std::fs::hard_link(&saved, &f.file).unwrap(),
            #[cfg(unix)]
            _ => {
                use std::os::unix::ffi::OsStrExt;
                let p = std::ffi::CString::new(f.file.as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
            }
            #[cfg(not(unix))]
            _ => unreachable!(),
        }
        assert!(run(
            &f.storage,
            &mut r,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
        assert_eq!(std::fs::read(saved).unwrap(), b"PRIVATE SOURCE");
        assert!(std::fs::symlink_metadata(&f.file).is_ok());
        f.unaffected();
    }
}
#[test]
fn file_removal_parent_replacement_does_not_adopt_same_named_copies() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let saved = f.base.path().join("keep-audio");
    std::fs::rename(f.file.parent().unwrap(), &saved).unwrap();
    std::fs::create_dir(f.file.parent().unwrap()).unwrap();
    std::fs::write(&f.file, b"PRIVATE SOURCE").unwrap();
    assert!(run(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(
        std::fs::read(saved.join("source.flac")).unwrap(),
        b"PRIVATE SOURCE"
    );
    assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
    f.unaffected();
}
#[test]
fn file_removal_progress_corruption_and_skipped_cursor_never_grant_removal() {
    for (key, value) in [
        ("version", serde_json::json!(9)),
        ("manifestHash", serde_json::json!("a".repeat(64))),
        ("planHash", serde_json::json!("a".repeat(64))),
        ("next", serde_json::json!(usize::MAX)),
        ("pending", serde_json::json!({"unexpected":true})),
        ("extra", serde_json::json!(true)),
        ("filePhase", serde_json::json!("removed")),
    ] {
        let f = Fixture::new();
        let r = f.begin(false);
        let mut db = f.storage.connection.lock().unwrap();
        let writer = super::super::fence::write_removal(
            &f.storage,
            &mut db,
            &r,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        let conn = writer.connection();
        let mut json = serde_json::to_value(&r.progress).unwrap();
        json[key] = value;
        conn.execute(
            "UPDATE maintenance_operations SET progress_json=?2 WHERE id=?1",
            params![f.operation, serde_json::to_string(&json).unwrap()],
        )
        .unwrap();
        drop(writer);
        drop(db);
        assert!(read(
            &f.storage,
            &f.operation,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
        assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
        f.unaffected();
    }
    let f = Fixture::new();
    let r = f.begin(false);
    let mut db = f.storage.connection.lock().unwrap();
    let writer = super::super::fence::write_removal(
        &f.storage,
        &mut db,
        &r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let conn = writer.connection();
    let mut progress = r.progress.clone();
    progress.next = 1;
    conn.execute(
        "UPDATE maintenance_operations SET progress_json=?2 WHERE id=?1",
        params![f.operation, progress.encode().unwrap()],
    )
    .unwrap();
    drop(writer);
    drop(db);
    let mut saved = read(
        &f.storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(run(
        &f.storage,
        &mut saved,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
    f.unaffected();
}
// Windows refuses to rename the held database that the test substitutes between checkpoints.
#[cfg(unix)]
#[test]
fn file_removal_database_replacement_between_checkpoints_stops_before_next_filesystem_mutation() {
    use crate::storage::test_support::never_cancelled;
    for phase in ["armed", "staged"] {
        let f = Fixture::new();
        // 製品が会議の削除に使う、フォルダー単位の要求。
        let census = Census::capture_directory(&f.storage, &f.meeting, &never_cancelled).unwrap();
        let review = Reviewed::confirm(&census, false).unwrap();
        let p = intent::prepare(&f.storage, &f.operation, &census, &never_cancelled).unwrap();
        let mut r = start(&f.storage, &p, &review, &never_cancelled).unwrap();
        let root = f.storage.root().to_owned();
        let database = root.join("meetings.sqlite3");
        let kept = f.base.path().join("kept.sqlite3");
        let changed = Cell::new(false);
        assert!(
            run_observed(&f.storage, &mut r, &never_cancelled, &|point| {
                if point == phase && !changed.replace(true) {
                    std::fs::rename(&database, &kept).unwrap();
                    std::fs::write(&database, b"KEEP REPLACEMENT DB WITHOUT SQLITE INIT").unwrap();
                }
            })
            .is_err(),
            "{phase}"
        );
        assert!(changed.get(), "{phase}");
        assert!(kept.is_file());
        assert_eq!(
            std::fs::read(&database).unwrap(),
            b"KEEP REPLACEMENT DB WITHOUT SQLITE INIT"
        );
        let original = root.join("meetings").join(&f.meeting);
        let reserved = root.join("meetings").join(r.reserved());
        let (present, absent) = if phase == "armed" {
            (&original, &reserved)
        } else {
            (&reserved, &original)
        };
        assert_eq!(
            std::fs::read(present.join("audio/source.flac")).ok(),
            Some(b"PRIVATE SOURCE".to_vec()),
            "{phase}"
        );
        assert!(!absent.exists(), "{phase}");
        assert!(f.storage.data_write_blocked());
        assert_eq!(std::fs::read(&f.other_file).unwrap(), b"KEEP OTHER AUDIO");
        assert_eq!(std::fs::read(&f.external).unwrap(), b"KEEP EXTERNAL EXPORT");
        // 元のDBへ戻せば、止まった位置の記録から残りの削除を再開できる。
        drop(f.storage);
        std::fs::remove_file(&database).unwrap();
        std::fs::rename(&kept, &database).unwrap();
        let storage = Storage::open(root).unwrap();
        let mut saved = read(&storage, &f.operation, &never_cancelled).unwrap();
        assert_eq!(saved.progress, r.progress, "{phase}");
        run(&storage, &mut saved, &never_cancelled).unwrap();
        assert!(saved.removed());
        assert!(!original.exists() && !reserved.exists(), "{phase}");
        assert_eq!(std::fs::read(&f.other_file).unwrap(), b"KEEP OTHER AUDIO");
    }
}
#[test]
fn file_removal_long_original_path_cold_reopens_reserved_path_beyond_census_limit() {
    let f = Fixture::new();
    let file = f
        .storage
        .root()
        .join(format!("meetings/{}/{}/f", f.meeting, "z".repeat(185)));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"LONG PATH SOURCE").unwrap();
    f.storage
        .register_ready_meeting_asset(
            &f.meeting,
            &mon_native::test_support::slash(file.strip_prefix(f.storage.root()).unwrap()),
            "audio/flac",
        )
        .unwrap();
    let mut r = f.begin(false);
    assert_eq!(
        r.target().unwrap().path,
        file.strip_prefix(f.storage.root())
            .unwrap()
            .to_str()
            .unwrap()
            .replace(std::path::MAIN_SEPARATOR, "/")
    );
    let stop = Cell::new(false);
    assert!(run_observed(&f.storage, &mut r, &|| stop.get(), &|p| {
        if p == "staged" {
            stop.set(true);
        }
    })
    .is_err());
    let staged = file.parent().unwrap().join(r.reserved());
    assert!(
        staged
            .strip_prefix(f.storage.root())
            .unwrap()
            .as_os_str()
            .len()
            > 256
    );
    assert_eq!(std::fs::read(staged).unwrap(), b"LONG PATH SOURCE");
    let root = f.storage.root().to_owned();
    drop(f.storage);
    let storage = Storage::open(root).unwrap();
    let mut r = read(
        &storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    run(
        &storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(r.removed());
    assert_eq!(std::fs::read(&f.other_file).unwrap(), b"KEEP OTHER AUDIO");
}
#[test]
fn file_removal_many_explicit_files_keep_progress_bounded_and_complete_all_observed_paths() {
    let f = Fixture::new();
    for n in 0..200 {
        std::fs::write(
            f.file.parent().unwrap().join(format!("z-{n:04}.txt")),
            b"EXPLICIT REVIEW",
        )
        .unwrap();
    }
    let mut r = f.begin(true);
    assert!(serde_json::to_vec(r.confirmed.manifest()).unwrap().len() > 65536);
    assert!(r.progress.encode().unwrap().len() < 4096);
    run(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(r.removed());
    assert_eq!(r.progress.next, 203);
    assert!(r.progress.encode().unwrap().len() < 4096);
    assert!(!f.file.parent().unwrap().exists());
    f.unaffected();
}

#[test]
#[ignore = "subprocess fixture; invoked by file removal SIGKILL parent"]
fn file_removal_checkpoint_child_fixture() {
    let base = PathBuf::from(std::env::var("MON_REMOVE_TEST_BASE").unwrap());
    let phase = std::env::var("MON_REMOVE_TEST_PHASE").unwrap();
    let f = Fixture::at(tempfile::tempdir_in(&base).unwrap());
    let mut r = f.begin(false);
    let renamed = Cell::new(0usize);
    run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|point| {
            if point == "renamed" {
                renamed.set(renamed.get() + 1);
            }
            let matches = phase == point
                || (phase == "directoryRenamed" && point == "renamed" && renamed.get() == 2)
                || (phase == "rootRenamed" && point == "renamed" && renamed.get() == 3);
            if matches {
                let receipt = serde_json::to_vec(&(
                    f.storage.root(),
                    &f.operation,
                    &f.meeting,
                    &f.other,
                    &f.other_file,
                    &f.external,
                ))
                .unwrap();
                std::fs::write(base.join("ready.tmp"), receipt).unwrap();
                std::fs::rename(base.join("ready.tmp"), base.join("ready.json")).unwrap();
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        },
    )
    .unwrap();
    panic!("removal checkpoint not reached");
}
#[test]
fn file_removal_sigkill_at_eight_boundaries_reopens_and_finishes_without_touching_other_data() {
    for phase in [
        "armed",
        "renamed",
        "staged",
        "unlinked",
        "advanced",
        "filesRemoved",
        "directoryRenamed",
        "rootRenamed",
    ] {
        let base = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::deletion::removal::tests::file_removal_checkpoint_child_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("MON_REMOVE_TEST_BASE", base.path())
            .env("MON_REMOVE_TEST_PHASE", phase)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap();
        let ready = base.path().join("ready.json");
        let start = std::time::Instant::now();
        while !ready.exists() {
            if child.try_wait().unwrap().is_some()
                || start.elapsed() > std::time::Duration::from_secs(20)
            {
                let _ = child.kill();
                let _ = child.wait();
                panic!("removal checkpoint not reached: {phase}");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child.kill().unwrap();
        assert!(mon_native::test_support::was_killed(child.wait().unwrap()));
        let (root, operation, meeting, other, other_file, external): (
            PathBuf,
            String,
            String,
            String,
            PathBuf,
            PathBuf,
        ) = serde_json::from_slice(&std::fs::read(ready).unwrap()).unwrap();
        assert!(root
            .canonicalize()
            .unwrap()
            .starts_with(base.path().canonicalize().unwrap()));
        let storage = Storage::open(root).unwrap();
        let target = storage.get_meeting(&meeting).unwrap().unwrap();
        let other = storage.get_meeting(&other).unwrap().unwrap();
        assert!(!storage.data_write_blocked(), "{phase}");
        assert!(storage.require_global_data_writable().is_err(), "{phase}");
        assert!(
            storage
                .rename_meeting(&target.id, "TARGET RENAME", target.lock_version)
                .is_err(),
            "{phase}"
        );
        let mut r = read(
            &storage,
            &operation,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        run(
            &storage,
            &mut r,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        assert!(r.removed());
        assert!(!storage.root().join(format!("meetings/{meeting}")).exists());
        assert!(storage.get_meeting(&meeting).unwrap().is_some());
        storage
            .rename_meeting(&other.id, "UNRELATED RENAME", other.lock_version)
            .unwrap();
        assert_eq!(std::fs::read(other_file).unwrap(), b"KEEP OTHER AUDIO");
        assert_eq!(std::fs::read(external).unwrap(), b"KEEP EXTERNAL EXPORT");
        assert!(storage.require_global_data_writable().is_err(), "{phase}");
        assert!(
            storage
                .rename_meeting(&target.id, "TARGET RENAME", target.lock_version)
                .is_err(),
            "{phase}"
        );
    }
}

#[test]
fn file_removal_reserved_names_and_header_bounds_reject_overflow_without_adopting_scope() {
    let operation = "11111111-1111-4111-8111-111111111111";
    for suffix in ["0", "199999", "r1-0", "r32-199999"] {
        assert!(crate::storage::deletion::files::valid_reservation_root(
            &format!("meetings/.mon-delete-{operation}-{suffix}")
        ));
    }
    for suffix in [
        "01",
        "200000",
        "r0-0",
        "r33-0",
        "r01-0",
        "1/child",
        "1/../neighbor",
        "-1",
        "999999999999999999999999999999999999",
    ] {
        assert!(!crate::storage::deletion::files::valid_reservation_root(
            &format!("meetings/.mon-delete-{operation}-{suffix}")
        ));
    }
    let f = Fixture::new();
    let r = f.begin(false);
    let mut bounded = r.manifest.clone();
    bounded.version = 2;
    bounded.reservation_roots = (0..256)
        .map(|n| format!("meetings/.mon-delete-{}-r1-{n}", f.operation))
        .collect();
    bounded.reservation_roots.sort();
    bounded.validate_roots().unwrap();
    assert!(r
        .progress
        .reservation_roots(&bounded, &f.operation)
        .is_err());
    let mut invalid = bounded.clone();
    invalid
        .reservation_roots
        .push(format!("meetings/.mon-delete-{}-r2-0", f.operation));
    invalid.reservation_roots.sort();
    assert!(invalid.validate_roots().is_err());
    invalid = bounded.clone();
    invalid.reservation_roots.reverse();
    assert!(invalid.validate_roots().is_err());
    invalid = bounded.clone();
    invalid.reservation_roots[1] = invalid.reservation_roots[0].clone();
    assert!(invalid.validate_roots().is_err());
    invalid = bounded;
    invalid.version = 1;
    assert!(invalid.validate_roots().is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
    f.unaffected();
}

#[test]
fn file_removal_cached_builtin_schema_never_adopts_a_changed_live_constraint() {
    let f = Fixture::new();
    let r = f.begin(false);
    // Warm the fixed built-in reference schema.
    read(
        &f.storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let mut db = f.storage.connection.lock().unwrap();
    let writer = crate::storage::deletion::fence::write_removal(
        &f.storage,
        &mut db,
        &r,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let conn = writer.connection();
    conn.execute_batch("DROP TRIGGER maintenance_operation_fixed")
        .unwrap();
    drop(writer);
    drop(db);
    assert!(read(
        &f.storage,
        &f.operation,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
    f.unaffected();
}
