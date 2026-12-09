use super::fixture::Fixture;
use super::*;

#[test]
fn update_cancels_pending_move_and_keeps_the_old_root_and_partial_copy() {
    let f = Fixture::new();
    let config = f.base.path().join("config");
    let app_data = f.base.path().join("app-data");
    let target = f.base.path().join("partial-copy");
    let source = f.storage.root().to_owned();
    crate::native_fs::private_directories(&target, true).unwrap();
    let sentinel = target.join("partial");
    f.bootstrap
        .begin_move(
            &Uuid::new_v4().to_string(),
            &Uuid::new_v4().to_string(),
            &target.canonicalize().unwrap(),
            &"a".repeat(64),
            0,
        )
        .unwrap();
    std::fs::write(&sentinel, b"partial data").unwrap();
    let original = f.bootstrap.read().unwrap().unwrap();
    let archive = config.join(format!(".retired-move-{}.json", original.bytes_hash));
    // 設定の書き換え前に中断し、保全記録だけがある状態で更新を再開する。
    recovery::write_new(&archive, &original.bytes).unwrap();
    drop(f.storage);
    drop(f.bootstrap);

    for _ in 0..2 {
        let bootstrap = Bootstrap::open_for_startup(&config, &app_data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        assert_eq!(storage.root(), source);
        storage.create_meeting("write after update").unwrap();
        let record = bootstrap.read().unwrap().unwrap().record;
        assert!(record.pending_move.is_none());
        assert_eq!(record.revision, original.record.revision + 1);
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"partial data");
        assert_eq!(std::fs::read(&archive).unwrap(), original.bytes);
    }
}

#[test]
fn update_keeps_selected_destination_and_never_resumes_old_source_cleanup() {
    let f = Fixture::new();
    let config = f.base.path().join("config");
    let app_data = f.base.path().join("app-data");
    let source = f.storage.root().to_owned();
    let sentinel = source.join("old-data");
    std::fs::write(&sentinel, b"original data").unwrap();
    let meeting = f.storage.create_meeting("old registered files").unwrap();
    let paths = ["first", "remaining"].map(|name| {
        let relative = PathBuf::from("meetings").join(&meeting.id).join(name);
        let file = source.join(&relative);
        crate::native_fs::private_directories(file.parent().unwrap(), true).unwrap();
        std::fs::write(&file, b"registered asset").unwrap();
        f.storage
            .register_ready_meeting_asset(&meeting.id, &relative, "application/octet-stream")
            .unwrap();
        relative
    });
    let mut prepared = f.prepared();
    let preview = prepared.preview();
    let receipt = prepared
        .publish_with_cleanup(
            &f.bootstrap,
            &f.storage,
            &preview.confirmation_id,
            true,
            &|| false,
            &|_| {},
        )
        .unwrap();
    let original = f.bootstrap.read().unwrap().unwrap();
    assert!(original
        .record
        .direct_move
        .as_ref()
        .unwrap()
        .cleanup_hash
        .is_some());
    drop(prepared);
    drop(f.storage);
    drop(f.bootstrap);
    std::fs::remove_file(source.join(&paths[0])).unwrap();

    for _ in 0..2 {
        let bootstrap = Bootstrap::open_for_startup(&config, &app_data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        assert_eq!(storage.root(), receipt.destination);
        storage
            .create_meeting("write at selected destination")
            .unwrap();
        let record = bootstrap.read().unwrap().unwrap().record;
        assert!(record.direct_move.unwrap().cleanup_hash.is_none());
        assert_eq!(record.revision, original.record.revision + 1);
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"original data");
        assert!(!source.join(&paths[0]).exists());
        assert_eq!(
            std::fs::read(source.join(&paths[1])).unwrap(),
            b"registered asset"
        );
        for path in &paths {
            assert_eq!(
                std::fs::read(storage.root().join(path)).unwrap(),
                b"registered asset"
            );
        }
        assert!(source.join("meetings.sqlite3").exists());
        assert!(receipt
            .destination
            .join(".mon-source-cleanup.json")
            .exists());
    }
}

#[test]
fn direct_move_keeps_completed_deletion_as_history_without_blocking_new_writes() {
    use crate::storage::deletion::operations::Prepared as Deletion;
    use mon_admission::Admission;

    let f = Fixture::new();
    let removed = f.storage.create_meeting("削除済みの会議").unwrap();
    let analysis = Admission::default();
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
