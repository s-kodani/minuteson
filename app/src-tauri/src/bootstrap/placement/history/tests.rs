use crate::storage::Storage;
use mon_core::hash::sha256_hex as hash;
use mon_startup::bootstrap::{
    fixture::CONFIG_NAME as NAME,
    placement_fixture::{Fixture, REGISTRY},
};
use rusqlite::{params, Connection, OpenFlags};
use std::{cell::Cell, os::unix::fs::symlink};
use uuid::Uuid;

fn delete_audio(f: &Fixture) {
    use crate::{analysis_worker::AnalysisController, storage::deletion::audio};
    let lease = AnalysisController::default()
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
fn deletion_relocation_history_install_binds_only_owned_destination_without_rewriting_native_rows()
{
    for full in [false, true] {
        let f = Fixture::new();
        delete_audio(&f);
        if full {
            use crate::{analysis_worker::AnalysisController, storage::deletion::operations};
            let mut prepared = operations::Prepared::fresh(
                &f.storage,
                &f.meeting,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
            let preview = prepared.preview();
            let lease = AnalysisController::default()
                .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
                .unwrap();
            assert!(
                prepared
                    .execute(
                        &f.storage,
                        &lease,
                        &preview.confirmation_id,
                        true,
                        &crate::test_support::never_cancelled,
                        &|_| {}
                    )
                    .unwrap()
                    .deleted
            );
        }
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
        let envelope: serde_json::Value = serde_json::from_slice(h.bytes()).unwrap();
        let before = std::fs::read(f.target.join("meetings.sqlite3")).unwrap();
        let first = p
            .install_history(&h, &crate::test_support::never_cancelled)
            .unwrap();
        assert_eq!(
            p.install_history(&h, &crate::test_support::never_cancelled)
                .unwrap(),
            first
        );
        let registry_before = std::fs::read(f.target.join(REGISTRY)).unwrap();
        let report = p
            .inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
            .unwrap();
        assert_eq!(report.checked_records, if full { 3 } else { 1 });
        assert_eq!(report.completed_records, report.checked_records);
        assert_eq!(report.kept_records, 0);
        report.require_clean().unwrap();
        let report_json = serde_json::to_value(&report).unwrap();
        assert_eq!(report_json["readOnly"], true);
        assert_eq!(report_json["executeAllowed"], false);
        assert_eq!(
            std::fs::read(f.target.join(REGISTRY)).unwrap(),
            registry_before
        );
        assert_eq!(
            std::fs::read(f.target.join("meetings.sqlite3")).unwrap(),
            before
        );
        let db = Connection::open(f.target.join(REGISTRY)).unwrap();
        let local: String = db
            .query_row(
                "SELECT local_json FROM relocation_history WHERE operation_id=?1",
                [&f.operation],
                |r| r.get(0),
            )
            .unwrap();
        let local: serde_json::Value = serde_json::from_str(&local).unwrap();
        assert_eq!(local["deletion_history"], envelope["deletion_history"]);
        let bound = &local["deletion_binding"];
        assert_eq!(bound["operation"], f.operation);
        assert_eq!(bound["targetRoot"], f.target.to_str().unwrap());
        assert_eq!(bound["nativeHash"], s.manifest_hash());
        assert_ne!(bound["root"], local["deletion_history"]["root"]);
        assert_ne!(bound["database"], local["deletion_history"]["database"]);
        let directories = bound["directories"].as_array().unwrap();
        assert_eq!(
            directories.len(),
            envelope["deletion_history"]["directories"]
                .as_array()
                .unwrap()
                .len()
        );
        assert!(directories.iter().any(|d| d["relativePath"] == "meetings"));
        for (copied, original) in directories.iter().zip(
            envelope["deletion_history"]["directories"]
                .as_array()
                .unwrap(),
        ) {
            assert_eq!(copied["relativePath"], original["relativePath"]);
            assert_eq!(copied["original"], original["identity"]);
            assert_ne!(copied["original"], copied["copied"]);
        }
        assert!(local.get("origins").is_none());
        assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
        p.verify(&s, &crate::test_support::never_cancelled).unwrap();
    }
}

#[test]
fn deletion_relocation_receiver_kept_audio_is_read_only_history() {
    use crate::{analysis_worker::AnalysisController, storage::deletion::audio};
    let f = Fixture::new();
    let lease = AnalysisController::default()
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
    audio::intent::keep_unstarted(
        &f.storage,
        &operation,
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    drop(lease);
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
    let before = std::fs::read(f.target.join("meetings.sqlite3")).unwrap();
    let report = p
        .inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
        .unwrap();
    assert_eq!(report.kept_records, 1);
    assert_eq!(report.completed_records, 0);
    report.require_clean().unwrap();
    assert_eq!(
        std::fs::read(f.target.join("meetings.sqlite3")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read(f.target.join(&f.relative)).unwrap(),
        b"original audio"
    );
    assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
    drop(p);
    drop(h);
    drop(s);
    let lease = AnalysisController::default()
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    assert!(audio::intent::removal::start(
        &f.storage,
        &operation,
        &lease,
        &crate::test_support::never_cancelled
    )
    .is_err());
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
    let lease = crate::analysis_worker::AnalysisController::default()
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
fn deletion_relocation_receiver_requires_installed_history_and_preserves_cancelled_copy() {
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
    assert!(p
        .inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
        .is_err());
    assert!(!f.target.join(REGISTRY).exists());
    p.install_history(&h, &crate::test_support::never_cancelled)
        .unwrap();
    let before = std::fs::read(f.target.join("meetings.sqlite3")).unwrap();
    assert!(p.inspect_deletion_handoff(&h, &|| true).is_err());
    let n = Cell::new(0);
    // Cancel after source verification has made progress, not just at entry.
    assert!(p
        .inspect_deletion_handoff(&h, &|| {
            let next = n.get() + 1;
            n.set(next);
            next > 24
        })
        .is_err());
    assert!(n.get() > 24);
    p.inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
        .unwrap()
        .require_clean()
        .unwrap();
    assert_eq!(
        std::fs::read(f.target.join("meetings.sqlite3")).unwrap(),
        before
    );
    for name in [
        "meetings.sqlite3-wal",
        "meetings.sqlite3-shm",
        "meetings.sqlite3-journal",
        ".mon-scratch.sqlite3-wal",
        ".mon-scratch.sqlite3-shm",
        ".mon-scratch.sqlite3-journal",
    ] {
        assert!(!f.target.join(name).exists());
    }
    assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
}

#[test]
fn deletion_relocation_receiver_rejects_native_row_or_proof_change_without_repair() {
    use rusqlite::config::DbConfig;
    for kind in ["row", "path", "extra"] {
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
        let db = Connection::open(f.target.join("meetings.sqlite3")).unwrap();
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
            .unwrap();
        match kind {
            "row" => {
                db.execute("UPDATE maintenance_operations SET consent_at=consent_at+1 WHERE kind='delete_assets'",[]).unwrap();
            }
            "path" => {
                db.execute("UPDATE maintenance_paths SET identity_hash=?1 WHERE relative_path=(SELECT relative_path FROM maintenance_paths LIMIT 1)",["a".repeat(64)]).unwrap();
            }
            _ => {
                db.execute("INSERT INTO maintenance_operations(id,kind,state,target_manifest_json,target_hash,progress_json,created_at,updated_at) VALUES(?1,'delete_assets','recovered','{}',?2,'{}',0,0)",params![Uuid::new_v4().to_string(),"a".repeat(64)]).unwrap();
            }
        }
        drop(db);
        let altered = std::fs::read(f.target.join("meetings.sqlite3")).unwrap();
        assert!(p
            .inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
            .is_err());
        assert_eq!(
            std::fs::read(f.target.join("meetings.sqlite3")).unwrap(),
            altered
        );
        assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
        assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
    }
}

#[test]
fn deletion_relocation_receiver_rejects_forged_origin_even_with_recomputed_json_hash() {
    use rusqlite::config::DbConfig;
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
    let db = Connection::open(f.target.join(REGISTRY)).unwrap();
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .unwrap();
    let local: String = db
        .query_row(
            "SELECT local_json FROM relocation_history WHERE operation_id=?1",
            [&f.operation],
            |r| r.get(0),
        )
        .unwrap();
    let mut local: serde_json::Value = serde_json::from_str(&local).unwrap();
    local["deletion_binding"]["root"] = local["deletion_history"]["root"].clone();
    let local = serde_json::to_string(&local).unwrap();
    db.execute(
        "UPDATE relocation_history SET local_json=?1,local_hash=?2 WHERE operation_id=?3",
        params![local, hash(local.as_bytes()), f.operation],
    )
    .unwrap();
    drop(db);
    let altered = std::fs::read(f.target.join(REGISTRY)).unwrap();
    assert!(p
        .inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
        .is_err());
    assert_eq!(std::fs::read(f.target.join(REGISTRY)).unwrap(), altered);
    assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
}

#[test]
fn deletion_relocation_receiver_rejects_replaced_owned_parent_after_installation() {
    for link in [false, true] {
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
        let directory = f.target.join("meetings").join(&f.meeting).join("audio");
        let original = directory.with_extension("retained");
        std::fs::rename(&directory, &original).unwrap();
        if link {
            symlink(&original, &directory).unwrap();
        } else {
            std::fs::create_dir(&directory).unwrap();
        }
        assert!(p
            .inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
            .is_err());
        assert!(original.exists());
        assert!(directory.exists());
        assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
    }
}

#[test]
fn deletion_relocation_history_install_rejects_replaced_destination_parent_and_keeps_both_roots() {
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
    let directory = f.target.join("meetings");
    let original = f.target.join("retained-meetings");
    std::fs::rename(&directory, &original).unwrap();
    symlink(&original, &directory).unwrap();
    assert!(p
        .install_history(&h, &crate::test_support::never_cancelled)
        .is_err());
    assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
    assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
    assert!(original.exists());
    assert!(!f.storage.root().join(&f.relative).exists());
}

#[test]
fn deletion_relocation_cutover_rejects_changed_owned_image_before_retirement_or_selection() {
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
    // A deletion history is no longer a blanket refusal. A real unowned change
    // must still fail before either old-source retirement or config publication.
    std::fs::write(f.target.join("unowned.txt"), b"KEEP UNOWNED IMAGE").unwrap();
    let before = std::fs::read(f.bootstrap.config_for_test().join(NAME)).unwrap();
    let confirmation = p.confirmation_id_for_test().to_owned();
    p.activate_for_restart(&h, &confirmation, 1, &crate::test_support::never_cancelled)
        .unwrap_err();
    assert_eq!(
        std::fs::read(f.bootstrap.config_for_test().join(NAME)).unwrap(),
        before
    );
    assert_eq!(f.bootstrap.view().unwrap().meeting_root, f.storage.root());
    assert!(!f.bootstrap.view().unwrap().restart_required);
    assert!(!f.storage.restart_required());
    assert!(p.verify(&s, &crate::test_support::never_cancelled).is_err());
    drop(p);
    drop(h);
    drop(s);
    f.storage.create_meeting("旧保存先で作業を継続").unwrap();
    assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
}
