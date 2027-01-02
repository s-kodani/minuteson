use super::*;

#[cfg(windows)]
#[test]
fn windows_hash_pin_denies_writes_allows_journaled_rename_and_unlink_and_expires() {
    let f = Fixture::new();
    let directory = crate::storage::deletion::fs::RootAnchor::directory(&f.root)
        .unwrap()
        .child(&f.package)
        .unwrap()
        .unwrap();
    {
        let _scope = crate::storage::deletion::verification::Scope::enter();
        let (_, sha) =
            crate::storage::deletion::verification::hash(&directory, "cli", &|| false).unwrap();
        assert!(std::fs::OpenOptions::new()
            .write(true)
            .open(f.path("cli"))
            .is_err());
        directory
            .rename_exclusive("cli", ".mon-delete-model-test")
            .unwrap();
        let (proof, after) = crate::storage::deletion::verification::hash(
            &directory,
            ".mon-delete-model-test",
            &|| false,
        )
        .unwrap();
        assert_eq!(sha, after);
        assert!(crate::storage::deletion::verification::hash(
            &directory,
            ".mon-delete-model-test",
            &|| true
        )
        .is_err());
        directory
            .unlink_staged(".mon-delete-model-test", false, &proof)
            .unwrap();
        assert!(!f.path(".mon-delete-model-test").exists());
    }
    std::fs::write(f.path("cli"), b"new generation").unwrap();
    let (_, sha) =
        crate::storage::deletion::verification::hash(&directory, "cli", &|| false).unwrap();
    assert_eq!(sha, mon_core::hash::sha256_hex(b"new generation"));
}

/// 会議の削除はフォルダーだけを確かめ、中のファイルを読まない。
#[test]
fn meeting_review_reads_no_payload_and_detects_changes() {
    use crate::storage::deletion::files::Census;
    let f = Fixture::new();
    let meeting = f.storage.list_meetings().unwrap()[0].id.clone();
    let folder = f.storage.root().join("meetings").join(&meeting);
    crate::native_fs::private_directories(&folder, true).unwrap();
    std::fs::write(folder.join("unclassified.bin"), vec![b'x'; 150000]).unwrap();
    let _measure = crate::operation_observation::Scope::enter("test", |_| {});
    let census = Census::capture_directory(&f.storage, &meeting, &|| false).unwrap();
    census.verify(&f.storage, &|| false).unwrap();
    assert_eq!(crate::operation_observation::measurements(), (0, 0));
    f.storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE meetings SET title='changed during review' WHERE id=?1",
            [&meeting],
        )
        .unwrap();
    assert!(census.verify(&f.storage, &|| false).is_err());
    assert!(folder.join("unclassified.bin").is_file());
}

#[test]
fn audio_review_releases_database_during_file_inspection_and_detects_changes() {
    let f = Fixture::new();
    let meeting = f.storage.list_meetings().unwrap()[0].id.clone();
    let folder = f.storage.root().join("meetings").join(&meeting);
    crate::native_fs::private_directories(&folder, true).unwrap();
    std::fs::write(folder.join("unclassified.bin"), vec![b'x'; 150000]).unwrap();
    let observed = Cell::new(false);
    let capture = |change: bool| {
        let changed = Cell::new(false);
        // 音声だけの削除はファイルの中身を読まないので、読み取りの計測は増えない。
        // 代わりに、DB の読み取りを終えて、ファイルの検査に移った後を見る。
        let metadata_read = Cell::new(false);
        let check = || {
            match f.storage.connection.try_lock() {
                Ok(db) => {
                    if metadata_read.get() {
                        observed.set(true);
                        if change && !changed.replace(true) {
                            db.execute(
                                "UPDATE meetings SET title='changed during review' WHERE id=?1",
                                [&meeting],
                            )
                            .unwrap();
                        }
                    }
                }
                Err(_) => metadata_read.set(true),
            }
            false
        };
        crate::storage::deletion::audio::Census::capture(&f.storage, &meeting, &check).map(|_| ())
    };
    capture(false).unwrap();
    assert!(
        observed.get(),
        "file inspection retained the shared connection"
    );
    assert!(capture(true).is_err());
    assert!(folder.join("unclassified.bin").is_file());
}
