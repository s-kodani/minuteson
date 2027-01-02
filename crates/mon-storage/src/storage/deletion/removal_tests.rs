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
        let census = Census::capture_directory(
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
    fn folder(&self) -> PathBuf {
        self.storage.root().join("meetings").join(&self.meeting)
    }
    fn reserved(&self, receipt: &Receipt) -> PathBuf {
        self.storage
            .root()
            .join("meetings")
            .join(receipt.reserved())
    }
    /// 会議のフォルダーを、同じ名前の別のフォルダーに置き換える。
    fn replace_folder(&self, retained: &std::path::Path, audio: &[u8]) {
        std::fs::rename(self.folder(), retained).unwrap();
        std::fs::create_dir_all(self.file.parent().unwrap()).unwrap();
        std::fs::write(&self.file, audio).unwrap();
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
    let census = Census::capture_directory(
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
fn file_removal_refuses_changed_review_or_live_files_before_start() {
    let f = Fixture::new();
    let (p, v) = f.prepared(false);
    let foreign = Fixture::new();
    let other_census = Census::capture_directory(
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
    let retained = f.base.path().join("retained");
    f.replace_folder(&retained, b"REPLACED BEFORE START");
    assert!(start(
        &f.storage,
        &p,
        &v,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(std::fs::read(&f.file).unwrap(), b"REPLACED BEFORE START");
    assert_eq!(
        std::fs::read(retained.join("audio/source.flac")).unwrap(),
        b"PRIVATE SOURCE"
    );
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
    for phase in ["armed", "staged", "unlinked", "advanced"] {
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
    let (folder, reserved) = (f.folder(), f.reserved(&r));
    // 改名した後、移動後の記録を保存する前に止める。
    assert!(run(&f.storage, &mut r, &|| reserved.exists()).is_err());
    assert!(!folder.exists());
    assert_eq!(
        std::fs::read(reserved.join("audio/source.flac")).unwrap(),
        b"PRIVATE SOURCE"
    );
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
    assert!(!reserved.exists());
    f.unaffected();
}
#[test]
fn file_removal_preserves_unknown_added_during_partial_removal() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let reserved = f.reserved(&r);
    let unknown = f.folder().join("new.txt");
    let added = Cell::new(false);
    // 予約名へ移した後に、元の名前で新しいフォルダーが作られた。
    assert!(run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|p| {
            if p == "staged" && !added.replace(true) {
                std::fs::create_dir(unknown.parent().unwrap()).unwrap();
                std::fs::write(&unknown, b"KEEP NEW UNKNOWN").unwrap();
            }
        }
    )
    .is_err());
    assert!(added.get() && !r.removed());
    assert!(!reserved.exists());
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
    assert_eq!(std::fs::read(&unknown).unwrap(), b"KEEP NEW UNKNOWN");
    f.unaffected();
}

#[test]
fn file_removal_reserved_collision_never_overwrites_observed_data() {
    for directory in [false, true] {
        let f = Fixture::new();
        let reserved = f
            .storage
            .root()
            .join(format!("meetings/.mon-delete-{}-0", f.operation));
        let kept = if directory {
            std::fs::create_dir(&reserved).unwrap();
            reserved.join("collision")
        } else {
            reserved.clone()
        };
        std::fs::write(&kept, b"KEEP COLLISION").unwrap();
        // 予約名の場所は、改名する前に確かめて止める。
        let mut r = f.begin(true);
        assert_eq!(f.reserved(&r), reserved);
        assert!(run(
            &f.storage,
            &mut r,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
        assert!(r.progress.pending.is_none());
        assert_eq!(std::fs::read(kept).unwrap(), b"KEEP COLLISION");
        assert_eq!(std::fs::read(&f.file).unwrap(), b"PRIVATE SOURCE");
        f.unaffected();
    }
}
#[test]
fn file_removal_source_name_race_refuses_wrong_folder_without_moving_or_deleting_it() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let reserved = f.reserved(&r);
    let saved = f.base.path().join("kept-original");
    let raced = Cell::new(false);
    assert!(run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|p| {
            if p == "armed" && !raced.replace(true) {
                f.replace_folder(&saved, b"KEEP WRONG OBJECT");
            }
        }
    )
    .is_err());
    assert!(raced.get());
    assert_eq!(
        std::fs::read(saved.join("audio/source.flac")).unwrap(),
        b"PRIVATE SOURCE"
    );
    assert_eq!(std::fs::read(&f.file).unwrap(), b"KEEP WRONG OBJECT");
    assert!(!reserved.exists());
    assert!(!r.removed());
    f.unaffected();
}
#[test]
fn file_removal_changed_reserved_object_before_unlink_is_retained() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let reserved = f.reserved(&r);
    let saved = f.base.path().join("kept-staged");
    let raced = Cell::new(false);
    let result = run_observed(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled,
        &|p| {
            // Windows may refuse to rename the folder while the removal holds it.
            if p == "staged" && mon_native::test_support::rename_substitution(&reserved, &saved) {
                raced.set(true);
                std::fs::create_dir(&reserved).unwrap();
                std::fs::write(reserved.join("wrong"), b"KEEP WRONG RESERVED").unwrap();
            }
        },
    );
    if !raced.get() {
        return;
    }
    assert!(result.is_err());
    assert_eq!(
        std::fs::read(saved.join("audio/source.flac")).unwrap(),
        b"PRIVATE SOURCE"
    );
    assert_eq!(
        std::fs::read(reserved.join("wrong")).unwrap(),
        b"KEEP WRONG RESERVED"
    );
    assert!(r.progress.pending.as_ref().unwrap().staged.is_some());
    f.unaffected();
}
#[test]
fn file_removal_late_links_hardlinks_and_fifo_never_reach_data_outside_the_folder() {
    let kinds: &[&str] = if cfg!(unix) {
        &["folder symlink", "symlink", "hardlink", "fifo"]
    } else {
        &["folder symlink", "symlink", "hardlink"]
    };
    for &kind in kinds {
        let f = Fixture::new();
        let mut r = f.begin(false);
        let saved = f.base.path().join("keep-source");
        std::fs::rename(f.file.parent().unwrap(), &saved).unwrap();
        let added = match kind {
            "folder symlink" => {
                let original = f.base.path().join("keep-folder");
                std::fs::rename(f.folder(), original).unwrap();
                if !mon_native::test_support::symlink(&saved, f.folder()) {
                    continue;
                }
                f.folder()
            }
            "symlink" => {
                if !mon_native::test_support::symlink(&saved, f.folder().join("audio")) {
                    continue;
                }
                f.folder().join("audio")
            }
            "hardlink" => {
                let link = f.folder().join("linked.flac");
                std::fs::hard_link(saved.join("source.flac"), &link).unwrap();
                link
            }
            #[cfg(unix)]
            _ => {
                use std::os::unix::ffi::OsStrExt;
                let pipe = f.folder().join("pipe");
                let p = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
                pipe
            }
            #[cfg(not(unix))]
            _ => unreachable!(),
        };
        let result = run(
            &f.storage,
            &mut r,
            &crate::storage::test_support::never_cancelled,
        );
        // 会議のフォルダー自体がリンクなら止める。中にあるリンクは、リンクだけを消す。
        assert_eq!(
            result.is_err(),
            kind == "folder symlink",
            "{kind}: {result:?}"
        );
        assert_eq!(
            std::fs::symlink_metadata(&added).is_ok(),
            kind == "folder symlink",
            "{kind}"
        );
        assert_eq!(
            std::fs::read(saved.join("source.flac")).unwrap(),
            b"PRIVATE SOURCE",
            "{kind}"
        );
        f.unaffected();
    }
}
#[test]
fn file_removal_folder_replacement_does_not_adopt_same_named_copies() {
    let f = Fixture::new();
    let mut r = f.begin(false);
    let saved = f.base.path().join("keep-folder");
    f.replace_folder(&saved, b"PRIVATE SOURCE");
    assert!(run(
        &f.storage,
        &mut r,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(r.progress.next, 0);
    assert!(r.progress.pending.is_none());
    assert_eq!(
        std::fs::read(saved.join("audio/source.flac")).unwrap(),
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
        let mut r = f.begin(false);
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
#[ignore = "subprocess fixture; invoked by file removal SIGKILL parent"]
fn file_removal_checkpoint_child_fixture() {
    let base = PathBuf::from(std::env::var("MON_REMOVE_TEST_BASE").unwrap());
    let phase = std::env::var("MON_REMOVE_TEST_PHASE").unwrap();
    let f = Fixture::at(tempfile::tempdir_in(&base).unwrap());
    let mut r = f.begin(false);
    let reserved = f.reserved(&r);
    let reached = || {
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
    };
    run_observed(
        &f.storage,
        &mut r,
        &|| {
            // 通知のない位置は、ディスクの状態で見分ける。改名した直後と、中のファイルを
            // 消してフォルダーが残る時点。
            let source = reserved.join("audio/source.flac");
            if (phase == "renamed" && source.exists())
                || (phase == "removing" && reserved.exists() && !source.exists())
            {
                reached();
            }
            false
        },
        &|point| {
            if phase == point {
                reached();
            }
        },
    )
    .unwrap();
    panic!("removal checkpoint not reached");
}
#[test]
fn file_removal_sigkill_at_each_boundary_reopens_and_finishes_without_touching_other_data() {
    for phase in [
        "armed",
        "renamed",
        "staged",
        "removing",
        "unlinked",
        "advanced",
        "filesRemoved",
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
