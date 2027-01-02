use crate::bootstrap::{
    placement::fixture::{Fixture, REGISTRY},
    Bootstrap,
};
use crate::{storage::Storage, test_support::never_cancelled};
use mon_storage::test_support::backup_recovery::{
    prepare_recovery, recovery_listing, Outcome, Source,
};
use rusqlite::{params, Connection, OpenFlags};
use std::path::PathBuf;
use uuid::Uuid;

fn delete_audio(f: &Fixture) {
    use crate::storage::deletion::audio;
    use mon_admission::Admission;
    let lease = Admission::default()
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    let operation = Uuid::new_v4().to_string();
    audio::intent::prepare(
        &f.storage,
        &operation,
        &audio::Census::capture(
            &f.storage,
            &f.meeting,
            &crate::test_support::never_cancelled,
        )
        .unwrap(),
        audio::intent::Policy {
            include_unregistered_audio: true,
            retain_unclassified: true,
        },
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    audio::intent::removal::start(
        &f.storage,
        &operation,
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    audio::intent::removal::run(
        &f.storage,
        &operation,
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    audio::intent::removal::completion::finish(
        &f.storage,
        &operation,
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
}

#[test]
fn deletion_relocation_receiver_does_not_admit_old_consent_to_normal_storage_startup() {
    let f = Fixture::new();
    delete_audio(&f);
    let s = f
        .storage
        .prepare_relocation_snapshot(&crate::test_support::never_cancelled)
        .unwrap();
    f.intent(&s);
    let mut p = f
        .bootstrap
        .pending_placement_for_test(&f.operation, &s)
        .unwrap();
    p.copy(&s, &crate::test_support::never_cancelled).unwrap();
    let h = s
        .prepare_control_handoff(&crate::test_support::never_cancelled)
        .unwrap();
    p.install_history(&h, &crate::test_support::never_cancelled)
        .unwrap();
    p.inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
        .unwrap()
        .require_clean()
        .unwrap();
    let operation: String = Connection::open_with_flags(
        f.target.join("meetings.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT id FROM maintenance_operations WHERE kind='delete_assets'",
        [],
        |r| r.get(0),
    )
    .unwrap();
    drop(p);
    drop(h);
    drop(s);
    // The private inspection anchor is gone. Opening the real Storage does
    // not adopt historical identities or confer the previous consent.
    let copied = Storage::open(f.target.clone()).unwrap();
    assert!(copied.data_write_blocked());
    assert!(copied.create_meeting("NO AUTOMATIC ADMISSION").is_err());
    let lease = mon_admission::Admission::default()
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    assert!(crate::storage::deletion::audio::intent::removal::start(
        &copied,
        &operation,
        &lease,
        &crate::test_support::never_cancelled
    )
    .is_err());
    assert!(!f.storage.data_write_blocked());
    assert!(f.storage.create_meeting("SOURCE REMAINS WRITABLE").is_ok());
    assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
}

#[test]
fn restore_rebinding_current_reopen_preserves_installed_history_and_meeting_data() {
    let f = Fixture::new();
    let s = f
        .storage
        .prepare_relocation_snapshot(&never_cancelled)
        .unwrap();
    f.intent(&s);
    let mut p = f
        .bootstrap
        .pending_placement_for_test(&f.operation, &s)
        .unwrap();
    p.copy(&s, &never_cancelled).unwrap();
    let h = s.prepare_control_handoff(&never_cancelled).unwrap();
    p.install_history(&h, &never_cancelled).unwrap();
    drop(p);
    drop(h);
    drop(s);
    let db = Connection::open(f.target.join(REGISTRY)).unwrap();
    let original: String = db
        .query_row("SELECT local_json FROM relocation_history", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(db);
    let target = Storage::open(f.target.clone()).unwrap();
    assert_eq!(target.previous_storage_history().unwrap().len(), 1);
    assert!(target.get_meeting(&f.meeting).unwrap().is_some());
    let db = Connection::open(f.target.join(REGISTRY)).unwrap();
    assert_eq!(
        db.query_row("SELECT local_json FROM relocation_history", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        original
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
    assert_eq!(
        std::fs::read(f.target.join(&f.relative)).unwrap(),
        b"original audio"
    );
}

fn kept_scratch(f: &Fixture) -> (String, PathBuf) {
    let stage = f
        .storage
        .prepare_relocation_snapshot(&never_cancelled)
        .unwrap();
    let path = stage.image_for_test().parent().unwrap().to_owned();
    std::fs::write(path.join("unknown"), b"kept old-root body").unwrap();
    drop(stage);
    let id = recovery_listing(&f.storage)
        .unwrap()
        .items
        .iter()
        .find(|i| i.source == Source::Scratch)
        .unwrap()
        .operation_id
        .clone();
    let mut confirm = prepare_recovery(&f.storage, Source::Scratch, &id, &never_cancelled).unwrap();
    assert_eq!(
        confirm
            .resolve(
                &f.storage,
                &confirm.preview().confirmation_id,
                true,
                &never_cancelled
            )
            .unwrap()
            .outcome,
        Outcome::Retained
    );
    (id, path)
}

#[test]
fn history_install_keeps_old_scratch_scope_on_target_startup_and_next_move_without_recursive_history(
) {
    let f = Fixture::new();
    let (_id, path) = kept_scratch(&f);
    let s = f
        .storage
        .prepare_relocation_snapshot(&never_cancelled)
        .unwrap();
    f.intent(&s);
    let mut p = f
        .bootstrap
        .pending_placement_for_test(&f.operation, &s)
        .unwrap();
    p.copy(&s, &never_cancelled).unwrap();
    let h = s.prepare_control_handoff(&never_cancelled).unwrap();
    p.install_history(&h, &never_cancelled).unwrap();
    drop(p);
    drop(h);
    drop(s);
    let target = Storage::open(f.target.clone()).unwrap();
    let old = target.previous_storage_history().unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].kept_scratch_areas, 1);
    assert_eq!(old[0].unresolved_scratch_areas, 1);
    assert_eq!(old[0].source_root, f.storage.root().to_str().unwrap());
    assert!(recovery_listing(&target).unwrap().items.is_empty());
    assert_eq!(
        std::fs::read(path.join("unknown")).unwrap(),
        b"kept old-root body"
    );
    // A second real placement using a synthetic bootstrap record only: current
    // app-root cutover remains a separate, not-yet-exposed production operation.
    let bdir = f
        ._base
        .path()
        .canonicalize()
        .unwrap()
        .join("second-bootstrap");
    let b = Bootstrap::open(
        &bdir,
        &f._base.path().canonicalize().unwrap().join("second-data"),
    )
    .unwrap();
    let seed = Storage::open(b.root().into()).unwrap();
    b.initialize_for_test(&seed).unwrap();
    drop(seed);
    b.replace_current_root_for_test(&f.target).unwrap();
    drop(b);
    let b = Bootstrap::open(
        &bdir,
        &f._base.path().canonicalize().unwrap().join("second-data"),
    )
    .unwrap();
    let next = f._base.path().canonicalize().unwrap().join("third-root");
    mon_native::fs::private_directories(&next, false).unwrap();
    let op = Uuid::new_v4().to_string();
    let native = target
        .prepare_relocation_snapshot(&never_cancelled)
        .unwrap();
    b.begin_move(
        &op,
        &Uuid::new_v4().to_string(),
        &next,
        native.manifest_hash(),
        0,
    )
    .unwrap();
    let mut second = b.pending_placement_for_test(&op, &native).unwrap();
    second.copy(&native, &never_cancelled).unwrap();
    let control = native.prepare_control_handoff(&never_cancelled).unwrap();
    second.install_history(&control, &never_cancelled).unwrap();
    let third = Storage::open(next.clone()).unwrap();
    assert_eq!(third.previous_storage_history().unwrap().len(), 2);
    let db = Connection::open(next.join(REGISTRY)).unwrap();
    let original: String = db
        .query_row(
            "SELECT local_json FROM relocation_history WHERE operation_id=?1",
            params![f.operation],
            |r| r.get(0),
        )
        .unwrap();
    let newest: String = db
        .query_row(
            "SELECT local_json FROM relocation_history WHERE operation_id=?1",
            params![op],
            |r| r.get(0),
        )
        .unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&original)
        .unwrap()
        .get("origins")
        .is_none());
    assert!(serde_json::from_str::<serde_json::Value>(&newest)
        .unwrap()
        .get("origins")
        .is_none());
    assert_eq!(
        std::fs::read(path.join("unknown")).unwrap(),
        b"kept old-root body"
    );
}
