use mon_storage::storage::Storage;
use mon_storage::test_support::restore_history::{kept_restore, retained_after_reopen};
use rusqlite::{params, Connection};
use uuid::Uuid;

#[test]
fn history_install_preserves_restore_keep_receipt_on_destination_startup() {
    use mon_startup::bootstrap::Bootstrap;
    use std::os::unix::fs::DirBuilderExt;
    let fixture = kept_restore();
    let first = &fixture.first;
    let area = tempfile::tempdir().unwrap();
    let base = area.path().canonicalize().unwrap();
    let config = base.join("config");
    let data = base.join("data");
    let b = Bootstrap::open(&config, &data).unwrap();
    let seed = Storage::open(b.root().into()).unwrap();
    b.initialize_for_test(&seed).unwrap();
    drop(seed);
    drop(b);
    // The test prepares a source bootstrap record, not a production cutover.
    mon_startup::bootstrap::set_test_root(&config, &data, fixture.storage.root());
    let b = Bootstrap::open(&config, &data).unwrap();
    let target = base.join("destination");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&target)
        .unwrap();
    let native = fixture
        .storage
        .prepare_relocation_snapshot(&mon_storage::storage::test_support::never_cancelled)
        .unwrap();
    let op = Uuid::new_v4().to_string();
    b.begin_move(
        &op,
        &Uuid::new_v4().to_string(),
        &target,
        native.manifest_hash(),
        0,
    )
    .unwrap();
    let mut p = b.pending_placement_for_test(&op, &native).unwrap();
    p.copy(
        &native,
        &mon_storage::storage::test_support::never_cancelled,
    )
    .unwrap();
    let control = native
        .prepare_control_handoff(&mon_storage::storage::test_support::never_cancelled)
        .unwrap();
    p.install_history(
        &control,
        &mon_storage::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert_eq!(
        Connection::open(target.join(".mon-scratch.sqlite3"))
            .unwrap()
            .query_row(
                "SELECT count(*) FROM relocation_restore_bindings",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    drop(p);
    drop(control);
    drop(native);
    let reopened = Storage::open(target.clone()).unwrap();
    assert!(retained_after_reopen(&reopened, &fixture.operation_id));
    assert_eq!(
        std::fs::read(first.join("unknown")).unwrap(),
        b"retained restore body"
    );
    assert_eq!(
        std::fs::read(
            target
                .join(first.strip_prefix(fixture.storage.root()).unwrap())
                .join("unknown")
        )
        .unwrap(),
        b"retained restore body"
    );
    let old = Connection::open(fixture.storage.root().join(".mon-scratch.sqlite3")).unwrap();
    let new = Connection::open(target.join(".mon-scratch.sqlite3")).unwrap();
    let read = |db: &Connection| -> String {
        db.query_row(
            "SELECT receipt_json FROM recovery_decisions WHERE operation_id=?1",
            params![fixture.operation_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(read(&old), read(&new));
}

use mon_startup::bootstrap::Bootstrap;
use mon_storage::test_support::restore_history::{
    corrupt_source_proof, fixture, history_count, manifest, pending, retry, start_scope, state,
    PendingRestoreFixture,
};
use std::os::unix::fs::DirBuilderExt;
use std::{
    io::Write,
    path::{Path, PathBuf},
};

fn move_to(f: &PendingRestoreFixture) -> (tempfile::TempDir, PathBuf) {
    move_storage(f.source())
}
fn move_storage(source: &Storage) -> (tempfile::TempDir, PathBuf) {
    let base = tempfile::tempdir().unwrap();
    let parent = base.path().canonicalize().unwrap();
    let config = parent.join("config");
    let data = parent.join("data");
    let b = Bootstrap::open(&config, &data).unwrap();
    let seed = Storage::open(b.root().into()).unwrap();
    b.initialize_for_test(&seed).unwrap();
    drop(seed);
    drop(b);
    mon_startup::bootstrap::set_test_root(&config, &data, source.root());
    let b = Bootstrap::open(&config, &data).unwrap();
    let target = parent.join("destination");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&target)
        .unwrap();
    let native = source
        .prepare_relocation_snapshot(&mon_storage::storage::test_support::never_cancelled)
        .unwrap();
    let op = Uuid::new_v4().to_string();
    b.begin_move(
        &op,
        &Uuid::new_v4().to_string(),
        &target,
        native.manifest_hash(),
        0,
    )
    .unwrap();
    let mut p = b.pending_placement_for_test(&op, &native).unwrap();
    p.copy(
        &native,
        &mon_storage::storage::test_support::never_cancelled,
    )
    .unwrap();
    let h = native
        .prepare_control_handoff(&mon_storage::storage::test_support::never_cancelled)
        .unwrap();
    let before = std::fs::read(target.join("meetings.sqlite3")).unwrap();
    p.install_history(&h, &mon_storage::storage::test_support::never_cancelled)
        .unwrap();
    p.verify(
        &native,
        &mon_storage::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert_eq!(
        std::fs::read(target.join("meetings.sqlite3")).unwrap(),
        before
    );
    assert_eq!(b.view().unwrap().meeting_root, source.root());
    (base, target)
}
fn count(target: &Path) -> i64 {
    Connection::open(target.join(".mon-scratch.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM relocation_restore_bindings",
            [],
            |r| r.get(0),
        )
        .unwrap()
}
#[test]
fn restore_rebinding_recovers_only_registered_copies_keeps_unknown_and_leaves_source_unchanged() {
    let f = fixture();
    let pending = pending(&f, "unknown");
    let old = f.source().root().join(&pending.file);
    let old_bytes = std::fs::read(&old).unwrap();
    let original_manifest: String = manifest(f.source(), &pending.id);
    let (_base, target) = move_to(&f);
    assert_eq!(count(&target), 1);
    let s = Storage::open(target.clone()).unwrap();
    assert!(!target.join(&pending.file).exists());
    assert_eq!(
        std::fs::read(target.join(&pending.directory).join("unknown")).unwrap(),
        b"unknown body"
    );
    assert_eq!(std::fs::read(old).unwrap(), old_bytes);
    assert_eq!(state(&s, &pending.id), "attention");
    let current_manifest = manifest(&s, &pending.id);
    assert_eq!(current_manifest, original_manifest);
    drop(s);
    let again = Storage::open(target.clone()).unwrap();
    assert_eq!(state(&again, &pending.id), "attention");
    assert!(f.source().root().join(&pending.file).exists());
}
#[test]
fn restore_rebinding_never_adopts_source_creation_gap_or_substituted_inode() {
    for mode in ["gap", "substituted"] {
        let f = fixture();
        let p = pending(&f, mode);
        let (_base, target) = move_to(&f);
        let before = std::fs::read(target.join(&p.file)).unwrap();
        let s = Storage::open(target.clone()).unwrap();
        assert_eq!(std::fs::read(target.join(&p.file)).unwrap(), before);
        assert_eq!(
            std::fs::read(f.source().root().join(&p.file)).unwrap(),
            before
        );
        assert_eq!(state(&s, &p.id), "attention");
    }
}
#[test]
fn restore_rebinding_refuses_destination_inode_substitution_without_touching_foreign_body() {
    let f = fixture();
    let p = pending(&f, "owned");
    let (_base, target) = move_to(&f);
    let path = target.join(&p.file);
    std::fs::rename(&path, target.join(&p.directory).join("copied-owned-body")).unwrap();
    std::fs::write(&path, b"foreign destination body").unwrap();
    let s = Storage::open(target.clone()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"foreign destination body");
    assert_eq!(state(&s, &p.id), "attention");
    assert!(f.source().root().join(&p.file).exists());
}
#[test]
fn restore_rebinding_second_move_translates_effective_ownership_without_adopting_unknown_files() {
    let f = fixture();
    let p = pending(&f, "unknown");
    let (_first, first) = move_to(&f);
    let source = Storage::open(first.clone()).unwrap();
    assert_eq!(state(&source, &p.id), "attention");
    let (_second, target) = move_storage(&source);
    let destination = Storage::open(target.clone()).unwrap();
    assert_eq!(count(&target), 1);
    assert_eq!(history_count(&destination), 2);
    assert_eq!(state(&destination, &p.id), "attention");
    for root in [f.source().root(), &first, &target] {
        assert_eq!(
            std::fs::read(root.join(&p.directory).join("unknown")).unwrap(),
            b"unknown body"
        );
    }
    assert!(f.source().root().join(&p.file).exists());
}
#[test]
fn restore_rebinding_reuses_same_batch_with_fresh_local_ownership_after_copied_cleanup() {
    let f = fixture();
    let p = pending(&f, "owned");
    let (_base, target) = move_to(&f);
    let s = Storage::open(target.clone()).unwrap();
    assert_eq!(state(&s, &p.id), "recovered");
    retry(&f, &s, &p);
    assert_eq!(state(&s, &p.id), "recovered");
    assert_eq!(
        std::fs::read(f.source().root().join(&p.file)).unwrap(),
        b"incomplete owned restore"
    );
    let scope: String = Connection::open(target.join(".mon-scratch.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT scope FROM relocation_restore_bindings WHERE operation_id=?1",
            params![p.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(scope, "local");
    drop(s);
    assert_eq!(state(&Storage::open(target).unwrap(), &p.id), "recovered");
}
#[test]
fn restore_rebinding_invalid_original_or_local_proof_is_preserved_without_cleanup() {
    for corrupt_source in [true, false] {
        let f = fixture();
        let p = pending(&f, "owned");
        if corrupt_source {
            corrupt_source_proof(f.source(), &p.id);
        }
        let (_base, target) = move_to(&f);
        if corrupt_source {
            assert_eq!(count(&target), 0);
        } else {
            let db = Connection::open(target.join(".mon-scratch.sqlite3")).unwrap();
            let sql: String = db
                .query_row(
                    "SELECT sql FROM sqlite_schema WHERE name='relocation_restore_binding_fixed'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            db.execute_batch("DROP TRIGGER relocation_restore_binding_fixed")
                .unwrap();
            db.execute(
                "UPDATE relocation_restore_bindings SET proof_hash=?1",
                params!["0".repeat(64)],
            )
            .unwrap();
            db.execute_batch(&sql).unwrap();
        }
        let bytes = std::fs::read(target.join(&p.file)).unwrap();
        let s = Storage::open(target.clone()).unwrap();
        assert_eq!(state(&s, &p.id), "attention");
        assert_eq!(std::fs::read(target.join(&p.file)).unwrap(), bytes);
    }
}
#[test]
#[ignore = "child process only; synthetic relocated root required"]
fn restore_rebinding_local_scope_crash_child() {
    let root = std::env::var("MON_RESTORE_REBINDING_ROOT").unwrap();
    let id = std::env::var("MON_RESTORE_REBINDING_ID").unwrap();
    let marker = std::env::var("MON_RESTORE_REBINDING_MARKER").unwrap();
    let s = Storage::open(PathBuf::from(root)).unwrap();
    start_scope(&s, &id);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)
        .unwrap();
    file.write_all(b"ready").unwrap();
    file.sync_all().unwrap();
    loop {
        std::thread::park();
    }
}
#[test]
fn restore_rebinding_sigkill_after_local_scope_commit_preserves_source_and_allows_same_batch_retry()
{
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    struct Reap(Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let f = fixture();
    let p = pending(&f, "owned");
    let (base, target) = move_to(&f);
    let s = Storage::open(target.clone()).unwrap();
    assert_eq!(state(&s, &p.id), "recovered");
    drop(s);
    let marker = base.path().join("ready");
    let mut child=Reap(Command::new(std::env::current_exe().unwrap()).args(["--exact","storage_integration_tests::restore_history::restore_rebinding_local_scope_crash_child","--ignored","--nocapture"]).env("MON_RESTORE_REBINDING_ROOT",&target).env("MON_RESTORE_REBINDING_ID",&p.id).env("MON_RESTORE_REBINDING_MARKER",&marker).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap());
    let start = Instant::now();
    while !marker.exists() {
        if let Some(code) = child.0.try_wait().unwrap() {
            panic!("child ended before marker: {code}");
        }
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(10));
    }
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let s = Storage::open(target.clone()).unwrap();
    assert_eq!(state(&s, &p.id), "recovered");
    retry(&f, &s, &p);
    assert!(f.source().root().join(&p.file).exists());
}
