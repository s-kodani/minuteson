use super::super::tests;
use super::*;

pub struct KeptRestore {
    pub storage: Storage,
    pub first: PathBuf,
    pub operation_id: String,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    _target_root: tempfile::TempDir,
}

pub fn kept_restore() -> KeptRestore {
    let f = tests::fixture();
    let batch = Uuid::new_v4().to_string();
    let ids = tests::ids(&f, &batch);
    let sealed = tests::sealed(&f, &ids);
    let first = read_meetings(sealed.connection())
        .unwrap()
        .into_iter()
        .map(|meeting| f.target.root.join("meetings").join(meeting.id))
        .next()
        .unwrap();
    {
        let db = f.target.connection.lock().unwrap();
        let journal = Journal::begin(&db, &f.target.root, &sealed, &ids).unwrap();
        let install = Installed::prepare_recorded(
            &f.target.root,
            &sealed,
            journal,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        std::fs::write(first.join("unknown"), b"retained restore body").unwrap();
        drop(install);
    }
    let item = f
        .target
        .recovery_listing()
        .unwrap()
        .items
        .into_iter()
        .find(|i| i.source == recovery::Source::RestoreAddition)
        .unwrap();
    let mut keep = f
        .target
        .prepare_recovery(
            recovery::Source::RestoreAddition,
            &item.operation_id,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
    keep.resolve(
        &f.target,
        &keep.preview().confirmation_id,
        true,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    drop(keep);
    drop(sealed);
    drop(ids);
    KeptRestore {
        _target_root: f.target_root,
        storage: f.target,
        first,
        operation_id: item.operation_id,
    }
}

pub fn retained_after_reopen(storage: &Storage, operation: &str) -> bool {
    storage
        .recovery_listing()
        .unwrap()
        .items
        .iter()
        .any(|item| item.operation_id == operation && item.retained)
}

pub struct PendingRestoreFixture(tests::Fixture);

impl PendingRestoreFixture {
    pub fn source(&self) -> &Storage {
        &self.0.target
    }
}

pub fn fixture() -> PendingRestoreFixture {
    PendingRestoreFixture(tests::fixture())
}

use tests::{ids, sealed};

pub struct Pending {
    pub id: String,
    pub batch: String,
    pub file: String,
    pub directory: String,
}
pub fn pending(fixture: &PendingRestoreFixture, mode: &str) -> Pending {
    let f = &fixture.0;
    let batch = Uuid::new_v4().to_string();
    let ids = ids(f, &batch);
    let sealed = sealed(f, &ids);
    let targets = targets(&sealed).unwrap();
    let file = targets
        .iter()
        .find(|t| t.kind == "file")
        .unwrap()
        .path
        .clone();
    let directory = file.split('/').take(2).collect::<Vec<_>>().join("/");
    let db = f.target.connection.lock().unwrap();
    let journal = Journal::begin(&db, &f.target.root, &sealed, &ids).unwrap();
    for relative in [&directory, &format!("{directory}/restored")] {
        let path = f.target.root.join(relative);
        std::fs::create_dir(&path).unwrap();
        journal
            .record(&path, &std::fs::symlink_metadata(&path).unwrap())
            .unwrap();
    }
    let path = f.target.root.join(&file);
    std::fs::write(&path, b"incomplete owned restore").unwrap();
    if mode != "gap" {
        journal
            .record(&path, &std::fs::symlink_metadata(&path).unwrap())
            .unwrap();
    }
    if mode == "substituted" {
        std::fs::rename(&path, f.target.root.join(&directory).join("old-owned-body")).unwrap();
        std::fs::write(&path, b"substituted unowned restore").unwrap();
    }
    if mode == "unknown" {
        std::fs::write(
            f.target.root.join(&directory).join("unknown"),
            b"unknown body",
        )
        .unwrap();
    }
    Pending {
        id: journal.id.clone(),
        batch,
        file,
        directory,
    }
}
pub fn retry(fixture: &PendingRestoreFixture, target: &Storage, p: &Pending) {
    let f = &fixture.0;
    let ids = ids(f, &p.batch);
    let sealed = sealed(f, &ids);
    let db = target.connection.lock().unwrap();
    let journal = Journal::begin(&db, &target.root, &sealed, &ids).unwrap();
    assert_eq!(journal.id, p.id);
    for relative in [&p.directory, &format!("{}/restored", p.directory)] {
        let path = target.root.join(relative);
        std::fs::create_dir(&path).unwrap();
        journal
            .record(&path, &std::fs::symlink_metadata(&path).unwrap())
            .unwrap();
    }
    let file = target.root.join(&p.file);
    std::fs::write(&file, b"new local retry body").unwrap();
    journal
        .record(&file, &std::fs::symlink_metadata(&file).unwrap())
        .unwrap();
    journal.recover().unwrap();
    assert!(!file.exists());
}
pub fn state(storage: &Storage, id: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT state FROM maintenance_operations WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap()
}

pub fn manifest(storage: &Storage, operation: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT target_manifest_json FROM maintenance_operations WHERE id=?1",
            [operation],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn corrupt_source_proof(source: &Storage, operation: &str) {
    let db = source.connection.lock().unwrap();
    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name='maintenance_path_fixed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.execute_batch("DROP TRIGGER maintenance_path_fixed")
        .unwrap();
    db.execute("UPDATE maintenance_paths SET identity_hash=?1 WHERE operation_id=?2 AND kind='file' AND identity_json IS NOT NULL",params!["0".repeat(64),operation]).unwrap();
    db.execute_batch(&sql).unwrap();
}

pub fn start_scope(storage: &Storage, operation: &str) {
    let root = storage.root();
    let current = Identity::read(&crate::native_fs::symlink_metadata(root).unwrap()).unwrap();
    relocation::start_local_scope(
        root,
        &storage.connection.lock().unwrap(),
        operation,
        &current,
    )
    .unwrap();
}

pub fn history_count(storage: &Storage) -> usize {
    storage.previous_storage_history().unwrap().len()
}
