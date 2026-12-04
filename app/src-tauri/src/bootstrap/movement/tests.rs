use crate::bootstrap::Bootstrap;
use mon_startup::bootstrap::movement::fixture::Fixture;

#[test]
fn direct_move_keeps_completed_deletion_as_history_without_blocking_new_writes() {
    use crate::analysis_worker::AnalysisController;
    use crate::storage::deletion::operations::Prepared as Deletion;

    let f = Fixture::new();
    let removed = f.storage.create_meeting("削除済みの会議").unwrap();
    let analysis = AnalysisController::default();
    {
        let lease = analysis
            .begin_data_maintenance(false, false, &|| false)
            .unwrap();
        let mut deletion = Deletion::fresh_directory(&f.storage, &removed.id, &|| false).unwrap();
        let review = deletion.preview();
        let outcome = deletion
            .execute(
                &f.storage,
                &lease,
                &review.confirmation_id,
                false,
                &|| false,
                &|_| {},
            )
            .unwrap();
        assert!(outcome.deleted);
    }
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    prepared
        .publish(
            &f.bootstrap,
            &f.storage,
            &preview.confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    drop(prepared);
    drop(f.storage);
    drop(f.bootstrap);

    let bootstrap = Bootstrap::open(
        &f.base.path().join("config"),
        &f.base.path().join("app-data"),
    )
    .unwrap();
    let storage = bootstrap.open_storage().unwrap();
    assert_eq!(storage.root(), preview.destination);
    assert!(storage.get_meeting(&removed.id).unwrap().is_none());
    storage.create_meeting("移動後の新規会議").unwrap();
    let database = storage.root().join("meetings.sqlite3");
    drop(storage);
    let db =
        rusqlite::Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let deletion_history: i64 = db.query_row(
        "SELECT count(*) FROM maintenance_operations WHERE kind='delete_meeting' AND state='completed'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(deletion_history, 1);
}
