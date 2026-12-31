use super::super::restore_ids::tests::fixture;
use super::*;
use std::cell::Cell;

fn read(storage: &Storage, output: &Path) -> archive::VerifiedArchive {
    let path = output.join("ledger.monbackup");
    storage
        .create_backup_archive(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    archive::read(
        &mut File::open(path).unwrap(),
        output,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
}

#[test]
fn restore_ledger_reservation_survives_reopen_and_same_plan_never_duplicates_or_touches_existing_meetings(
) {
    let source_root = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let source_storage = Storage::open(source_root.path().into()).unwrap();
    fixture(&source_storage, "reserve");
    let source = read(&source_storage, output.path());
    let batch = Uuid::new_v4().to_string();
    let ids = RestoreIds::prepare(
        &source,
        output.path(),
        &batch,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let plan = BatchPlan::new(&ids, &crate::storage::test_support::never_cancelled).unwrap();
    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    let existing = target.create_meeting("既存会議").unwrap();
    {
        let mut db = target.connection.lock().unwrap();
        let mut tx = db.transaction().unwrap();
        assert_eq!(
            plan.reserve(&mut tx, &crate::storage::test_support::never_cancelled)
                .unwrap(),
            BatchState::Prepared
        );
        assert_eq!(
            plan.reserve(&mut tx, &crate::storage::test_support::never_cancelled)
                .unwrap(),
            BatchState::Prepared
        );
        tx.commit().unwrap();
    }
    drop(target);
    let target = Storage::open(target_root.path().into()).unwrap();
    assert_eq!(target.list_meetings().unwrap(), vec![existing]);
    let mut db = target.connection.lock().unwrap();
    let mut tx = db.transaction().unwrap();
    assert_eq!(
        plan.reserve(&mut tx, &crate::storage::test_support::never_cancelled)
            .unwrap(),
        BatchState::Prepared
    );
    assert_eq!(
        tx.query_row("SELECT count(*) FROM restore_batches", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        tx.query_row("SELECT count(*) FROM restore_identity_maps", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        plan.count
    );
    assert!(tx
        .execute("UPDATE restore_identity_maps SET target_key='changed'", [])
        .is_err());
    assert!(tx.execute("DELETE FROM restore_batches", []).is_err());
    assert!(tx
        .execute("UPDATE restore_batches SET archive_id='changed'", [])
        .is_err());
    // Exercise only the ledger's terminal-state policy, not meeting publication.
    tx.execute(
        "UPDATE restore_batches SET state='published',published_at=1 WHERE batch_id=?1",
        params![batch],
    )
    .unwrap();
    assert_eq!(
        plan.reserve(&mut tx, &crate::storage::test_support::never_cancelled)
            .unwrap(),
        BatchState::Published
    );
    assert!(tx
        .execute(
            "UPDATE restore_batches SET state='prepared',published_at=NULL",
            []
        )
        .is_err());
    assert!(tx
        .execute(
            "INSERT INTO restore_identity_maps VALUES(?1,'operation','','other','other-new')",
            params![batch]
        )
        .is_err());
    tx.commit().unwrap();
}

#[test]
fn restore_ledger_rejects_same_batch_with_changed_mapping_archive_or_corrupted_persistent_map() {
    let root = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    fixture(&storage, "different");
    let mut source = read(&storage, output.path());
    let batch = Uuid::new_v4().to_string();
    let ids = RestoreIds::prepare(
        &source,
        output.path(),
        &batch,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let plan = BatchPlan::new(&ids, &crate::storage::test_support::never_cancelled).unwrap();
    let mut target = portable::schema().unwrap();
    {
        let mut tx = target.transaction().unwrap();
        plan.reserve(&mut tx, &crate::storage::test_support::never_cancelled)
            .unwrap();
        tx.commit().unwrap();
    }
    let alternative = RestoreIds::prepare(
        &source,
        output.path(),
        &batch,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let other =
        BatchPlan::new(&alternative, &crate::storage::test_support::never_cancelled).unwrap();
    {
        let mut tx = target.transaction().unwrap();
        assert!(other
            .reserve(&mut tx, &crate::storage::test_support::never_cancelled)
            .is_err());
        tx.commit().unwrap();
    }
    target.execute_batch("DROP TRIGGER restore_map_fixed; UPDATE restore_identity_maps SET target_key='changed' WHERE rowid=(SELECT min(rowid) FROM restore_identity_maps);").unwrap();
    {
        let mut tx = target.transaction().unwrap();
        assert!(plan
            .reserve(&mut tx, &crate::storage::test_support::never_cancelled)
            .unwrap_err()
            .contains("変更"));
        tx.commit().unwrap();
    }
    drop(other);
    drop(alternative);
    drop(plan);
    drop(ids);
    source.manifest.created_at += 1;
    let ids = RestoreIds::prepare(
        &source,
        output.path(),
        &batch,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let changed = BatchPlan::new(&ids, &crate::storage::test_support::never_cancelled).unwrap();
    let mut tx = target.transaction().unwrap();
    assert!(changed
        .reserve(&mut tx, &crate::storage::test_support::never_cancelled)
        .is_err());
    tx.commit().unwrap();
}

#[test]
fn restore_ledger_cancellation_rolls_back_its_savepoint_even_if_outer_transaction_commits() {
    let root = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    fixture(&storage, "cancel");
    let source = read(&storage, output.path());
    let ids = RestoreIds::prepare(&source, output.path(), &Uuid::new_v4().to_string(), &|| {
        false
    })
    .unwrap();
    let plan = BatchPlan::new(&ids, &crate::storage::test_support::never_cancelled).unwrap();
    let mut target = portable::schema().unwrap();
    let mut tx = target.transaction().unwrap();
    let calls = Cell::new(0);
    assert!(plan
        .reserve(&mut tx, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 4
        })
        .is_err());
    tx.commit().unwrap();
    assert_eq!(
        target
            .query_row("SELECT count(*) FROM restore_batches", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        target
            .query_row("SELECT count(*) FROM restore_identity_maps", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(BatchPlan::new(&ids, &|| true).is_err());
}

#[test]
fn provenance_ownership_is_checked_once_per_table_and_rejects_another_meetings_record() {
    use super::super::counted::OWNER_QUERIES;
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    fixture(&storage, "first");
    fixture(&storage, "second");
    let db = storage.connection.lock().unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    let archive = Uuid::new_v4().to_string();
    for (domain, sql) in [
        ("utterances", "SELECT u.id,a.meeting_id FROM utterances u JOIN analysis_revisions a ON a.id=u.analysis_revision_id"),
        ("analysis_revisions", "SELECT id,meeting_id FROM analysis_revisions"),
    ] {
        let rows: Vec<(String, String)> = db
            .prepare(sql)
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(rows.len() > 1);
        for (entity, meeting) in rows {
            db.execute(
                "INSERT INTO restore_provenance(id,meeting_id,domain,entity_key,source_archive,source_scope,source_key,restore_batch,restored_at) VALUES(?1,?2,?3,?4,?5,'',?4,?5,0)",
                params![Uuid::new_v4().to_string(), meeting, domain, entity, archive],
            )
            .unwrap();
        }
    }
    OWNER_QUERIES.set(0);
    super::validate_provenance(&db, &|| false).unwrap();
    assert_eq!(OWNER_QUERIES.get(), 2);
    db.execute(
        "INSERT INTO restore_provenance(id,meeting_id,domain,entity_key,source_archive,source_scope,source_key,restore_batch,restored_at)
         SELECT ?1,?2,domain,entity_key,source_archive,source_scope,?1,restore_batch,0 FROM restore_provenance LIMIT 1",
        params![Uuid::new_v4().to_string(), Uuid::new_v4().to_string()],
    )
    .unwrap();
    assert!(super::validate_provenance(&db, &|| false)
        .unwrap_err()
        .contains("別会議"));
}
