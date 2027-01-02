use super::*;

struct Fixture {
    storage: Storage,
    meeting: String,
    relative: String,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    _root: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::with_current_layout(crate::storage::schema_40::Layout::Lf)
    }
    fn with_current_layout(layout: crate::storage::schema_40::Layout) -> Self {
        let root = tempfile::tempdir().unwrap();
        if layout == crate::storage::schema_40::Layout::Crlf {
            let path = root.path().join("meetings.sqlite3");
            drop(private_file(&path).unwrap());
            let sql = crate::storage::current_schema::current_sql(layout);
            let db = Connection::open(&path).unwrap();
            db.execute_batch(&sql).unwrap();
            db.execute(
                "INSERT INTO schema_migrations VALUES(?1,?2,0)",
                rusqlite::params![
                    crate::storage::SCHEMA_VERSION as i64,
                    digest(sql.as_bytes())
                ],
            )
            .unwrap();
            drop(db);
        }
        let storage = Storage::open(root.path().into()).unwrap();
        let meeting = storage.create_meeting("移動前の会議").unwrap().id;
        let relative = format!("meetings/{meeting}/audio/original.flac");
        let path = storage.root.join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"original audio").unwrap();
        storage
            .register_ready_meeting_asset(&meeting, Path::new(&relative), "audio/flac")
            .unwrap();
        Self {
            _root: root,
            storage,
            meeting,
            relative,
        }
    }
}
fn snapshot(f: &Fixture) -> NativeSnapshot<'_> {
    f.storage
        .prepare_relocation_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap()
}
/// 以前に移した保存先と同じ配置。初回の起動と同じ照合だけを通す。
struct Placed {
    stage: scratch::Stage,
    expected: Manifest,
    _base: tempfile::TempDir,
}
impl Placed {
    fn new(f: &Fixture) -> Self {
        let saved = snapshot(f);
        let base = tempfile::tempdir().unwrap();
        let stage = scratch::Stage::create(base.path()).unwrap();
        for node in &saved.copied {
            let target = stage.path().join(&node.entry.relative_path);
            if node.entry.directory {
                scratch::directories(&target).unwrap();
            } else {
                copy_file(
                    &saved.image.join(&node.entry.relative_path),
                    &target,
                    node,
                    &|| false,
                )
                .unwrap();
            }
        }
        std::fs::copy(
            saved.image.join("meetings.sqlite3"),
            stage.path().join("meetings.sqlite3"),
        )
        .unwrap();
        Self {
            expected: saved.manifest.clone(),
            stage,
            _base: base,
        }
    }
    /// 管理ファイルの登録を変え、件数・SHA・表の記録をその状態に合わせる。
    /// 登録とファイルの照合（`assets`）だけが残る違いになる。
    fn register(&mut self, sql: &str) {
        let path = self.stage.path().join("meetings.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(&format!("PRAGMA journal_mode=DELETE; {sql}"))
            .unwrap();
        drop(db);
        let db = read_only(&path).unwrap();
        (self.expected.schema_hash, self.expected.tables) = census(&db, &|| false).unwrap();
        (self.expected.database_size, self.expected.database_hash) =
            digest_file(&path, &|| false).unwrap();
        self.expected.entries = inventory(self.stage.path(), true, &|| false)
            .unwrap()
            .into_iter()
            .map(|node| node.entry)
            .collect();
    }
    fn verify(&self) -> Result<(), String> {
        verify_placed_image_with_controls(self.stage.path(), &self.expected, &|| false, &[])
    }
}
fn native_tables(db: &Connection) -> (String, Vec<Table>) {
    census(db, &crate::storage::test_support::never_cancelled).unwrap()
}

#[test]
fn placed_current_database_is_validated_without_migration_and_keeps_cancellation() {
    let f = Fixture::new();
    let mut db = f.storage.connection.lock().unwrap();
    let before = native_tables(&db);
    validate_database(&mut db, &crate::storage::test_support::never_cancelled).unwrap();
    assert_eq!(native_tables(&db), before);
    verify_database_schema(&db).unwrap();
    assert!(validate_database(&mut db, &|| true).is_err());
    assert_eq!(native_tables(&db), before);
}

#[test]
fn placed_old_database_schema_is_rejected_without_mutation() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, checksum TEXT NOT NULL, applied_at INTEGER NOT NULL);
        INSERT INTO schema_migrations VALUES (38, 'old', 0);
        CREATE TABLE preserved(payload TEXT NOT NULL); INSERT INTO preserved VALUES ('keep');").unwrap();
    assert!(validate_database(&mut db, &crate::storage::test_support::never_cancelled).is_err());
    assert_eq!(
        db.query_row("SELECT payload FROM preserved", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "keep"
    );
}

#[test]
fn first_placement_schema39_and_41_validation_keeps_original_census_and_bytes() {
    use crate::storage::schema_40::Layout;
    for (version, layout) in [
        (39, Layout::Lf),
        (39, Layout::Crlf),
        (41, Layout::Lf),
        (41, Layout::Crlf),
    ] {
        let f = Fixture::with_current_layout(layout);
        let Placed {
            stage: destination,
            mut expected,
            _base,
        } = Placed::new(&f);
        let database = destination.path().join("meetings.sqlite3");
        // 旧版の確定済みイメージを再現するため、試験用のコピーだけを組み替える。
        let sql = if version == 39 {
            crate::storage::schema_40::previous_sql_for(layout).unwrap()
        } else {
            crate::storage::schema_41::current_sql(layout)
        };
        let mut db = Connection::open(&database).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=DELETE; PRAGMA foreign_keys=ON; DROP TRIGGER current_job_format; DROP TABLE meeting_tags; DROP TABLE tags;",
        )
        .unwrap();
        crate::storage::revert_to_schema_46(&db);
        db.execute_batch("PRAGMA legacy_alter_table=ON").unwrap();
        crate::storage::schema_45::replace_flow_table(&db, &sql, layout).unwrap();
        db.execute_batch("PRAGMA legacy_alter_table=OFF").unwrap();
        db.execute_batch(crate::storage::schema_42::job_format_trigger(&sql))
            .unwrap();
        db.execute_batch(&layout.with_line_endings(crate::storage::schema_43::DICTIONARY_SQL))
            .unwrap();
        db.execute_batch(
            &layout.with_line_endings(crate::storage::schema_43::SNAPSHOT_TRIGGER_SQL),
        )
        .unwrap();
        if version == 39 {
            let start = sql
                .find("CREATE TRIGGER audio_import_ready_assets ")
                .unwrap();
            let end = start
                + sql[start..]
                    .find(&layout.with_line_endings("\n\n"))
                    .unwrap();
            db.execute_batch(&format!("DROP TABLE IF EXISTS salvage_meetings; DROP TABLE IF EXISTS salvage_receipt; DROP TRIGGER audio_import_ready_assets; {}",&sql[start..end])).unwrap();
        }
        if version >= 41 {
            db.execute_batch(&layout.with_line_endings(crate::storage::schema_43::DIAGNOSTICS_SQL))
                .unwrap();
        }
        db.execute(
            "UPDATE schema_migrations SET version=?1,checksum=?2",
            params![version, digest(sql.as_bytes())],
        )
        .unwrap();
        assert!(
            validate_placed_database(&mut db, &|| false).is_err(),
            "旧形式のイメージは読み取り専用で照合する"
        );
        drop(db);
        let mut db = read_only(&database).unwrap();
        let (schema, tables) = census(&db, &|| false).unwrap();
        expected.schema_hash = schema;
        expected.tables = tables;
        let (size, hash) = digest_file(&database, &|| false).unwrap();
        expected.database_size = size;
        expected.database_hash = hash;
        let original = std::fs::read(&database).unwrap();
        validate_placed_database(&mut db, &|| false).unwrap();
        drop(db);
        verify_placed_image_with_controls(destination.path(), &expected, &|| false, &[]).unwrap();
        assert!(
            verify_placed_image_with_controls(destination.path(), &expected, &|| true, &[])
                .is_err()
        );
        assert_eq!(std::fs::read(&database).unwrap(), original);
        assert_eq!(
            std::fs::read(destination.path().join(&f.relative)).unwrap(),
            b"original audio"
        );
        verify_database_schema(&f.storage.connection.lock().unwrap()).unwrap();
        let mut db = Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE unknown_source(id INTEGER); PRAGMA query_only=ON;")
            .unwrap();
        assert!(validate_placed_database(&mut db, &|| false).is_err());
    }
}

#[test]
fn native_image_preserves_wal_ids_all_tables_settings_and_unregistered_audio() {
    let f = Fixture::new();
    let unregistered = f
        .storage
        .root
        .join(format!("meetings/{}/audio/unregistered.part", f.meeting));
    std::fs::write(&unregistered, b"unregistered recording").unwrap();
    let temp = f.storage.root.join("temp/interrupted-job");
    std::fs::create_dir_all(temp.join("empty")).unwrap();
    std::fs::write(temp.join("processing.log"), b"local log").unwrap();
    let settings = r#"{"path":"/Users/local/models","theme":"dark"}"#;
    {
        let db = f.storage.connection.lock().unwrap();
        db.execute("INSERT INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES('local-test',?1,?2,1,1)", params![settings,digest(settings.as_bytes())]).unwrap();
    }
    assert!(
        f.storage
            .root
            .join("meetings.sqlite3-wal")
            .metadata()
            .unwrap()
            .len()
            > 0
    );
    let saved = snapshot(&f);
    assert_eq!(saved.manifest.version, 1);
    assert_eq!(saved.manifest.assets[0].meeting_id, f.meeting);
    assert_eq!(saved.manifest.assets[0].relative_path, f.relative);
    let source = f.storage.connection.lock().unwrap();
    let target = read_only(&saved.image.join("meetings.sqlite3")).unwrap();
    assert_eq!(native_tables(&source), native_tables(&target));
    let kept: String = target
        .query_row(
            "SELECT value_json FROM app_settings WHERE key='local-test'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, settings);
    assert_eq!(
        target
            .query_row("SELECT id FROM meetings", [], |r| r.get::<_, String>(0))
            .unwrap(),
        f.meeting
    );
    drop(source);
    assert_eq!(
        std::fs::read(saved.image.join(&f.relative)).unwrap(),
        b"original audio"
    );
    assert_eq!(
        std::fs::read(
            saved
                .image
                .join(unregistered.strip_prefix(&f.storage.root).unwrap())
        )
        .unwrap(),
        b"unregistered recording"
    );
    assert_eq!(
        std::fs::read(saved.image.join("temp/interrupted-job/processing.log")).unwrap(),
        b"local log"
    );
    assert!(saved.image.join("temp/interrupted-job/empty").is_dir());
    assert!(!saved.image.join("meetings.sqlite3-wal").exists());
    assert!(!saved.image.join("meetings.sqlite3-shm").exists());
    for node in &saved.copied {
        mon_native::test_support::assert_owner_only(&saved.image.join(&node.entry.relative_path));
    }
    assert_eq!(
        saved.manifest_hash(),
        digest(&serde_json::to_vec(saved.manifest()).unwrap())
    );
    saved
        .verify(&crate::storage::test_support::never_cancelled)
        .unwrap();
    saved
        .verify_source(&crate::storage::test_support::never_cancelled)
        .unwrap();
}

#[test]
fn census_detects_type_content_duplicate_count_and_schema_without_row_order_dependence() {
    let a = Connection::open_in_memory().unwrap();
    let b = Connection::open_in_memory().unwrap();
    for db in [&a, &b] {
        db.execute_batch("CREATE TABLE payload(value); INSERT INTO payload VALUES(1),('1'),(x'31'),(NULL),(1.0);").unwrap();
    }
    assert_eq!(native_tables(&a), native_tables(&b));
    b.execute_batch(
        "DELETE FROM payload; INSERT INTO payload VALUES(NULL),(1.0),(x'31'),('1'),(1);",
    )
    .unwrap();
    assert_eq!(native_tables(&a), native_tables(&b));
    b.execute(
        "UPDATE payload SET value='different' WHERE value IS NULL",
        [],
    )
    .unwrap();
    assert_ne!(native_tables(&a), native_tables(&b));
    b.execute("UPDATE payload SET value=NULL WHERE value='different'", [])
        .unwrap();
    assert_eq!(native_tables(&a), native_tables(&b));
    b.execute("INSERT INTO payload VALUES(1)", []).unwrap();
    assert_ne!(native_tables(&a), native_tables(&b));
    b.execute_batch("CREATE TABLE extra(value);").unwrap();
    assert_ne!(native_tables(&a).0, native_tables(&b).0);
}

#[test]
fn change_time_only_update_is_not_a_change_and_old_proofs_still_load() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("source");
    std::fs::write(&path, b"data").unwrap();
    let read = || Proof::read(&crate::native_fs::symlink_metadata(&path).unwrap()).unwrap();
    let before = read();

    mon_native::change_time::advance(&path);
    assert_eq!(read(), before);

    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&path, b"other").unwrap();
    assert_ne!(read(), before);

    // A proof saved by an earlier version still has the retired `change`
    // field; it is read, and a proof written now does not have it.
    let mut old = serde_json::to_value(&before).unwrap();
    assert!(old.get("change").is_none());
    old["change"] = serde_json::json!([8, 9]);
    let loaded: Proof = serde_json::from_value(old).unwrap();
    assert_eq!(loaded, before);
    assert!(serde_json::to_value(&loaded)
        .unwrap()
        .get("change")
        .is_none());
}

#[test]
fn placed_image_rejects_added_removed_modified_and_unknown_root_files() {
    for (change, reason) in [
        ("added", "配置先の件数・相対パス・SHAが一致しません"),
        ("removed", "配置先の件数・相対パス・SHAが一致しません"),
        ("modified", "配置先の件数・相対パス・SHAが一致しません"),
        ("root", "配置先に未確認のファイルがあります"),
    ] {
        let f = Fixture::new();
        let placed = Placed::new(&f);
        placed.verify().unwrap();
        let file = placed.stage.path().join(&f.relative);
        match change {
            "added" => std::fs::write(file.with_extension("part"), b"unknown").unwrap(),
            "removed" => std::fs::remove_file(&file).unwrap(),
            "modified" => std::fs::write(&file, b"another audio.").unwrap(),
            "root" => std::fs::write(placed.stage.path().join("unknown"), b"unknown").unwrap(),
            _ => unreachable!(),
        }
        assert_eq!(placed.verify().unwrap_err(), reason, "{change}");
    }
}

#[test]
fn placed_image_accepts_missing_and_corrupt_assets_but_rejects_mismatched_registration() {
    for (state, body, accepted) in [
        ("missing", None, true),
        ("missing", Some(b"original audio".as_slice()), false),
        ("corrupt", Some(b"broken retained audio".as_slice()), true),
        ("ready", Some(b"wrong audio".as_slice()), false),
        ("ready", None, false),
    ] {
        let f = Fixture::new();
        let mut placed = Placed::new(&f);
        let file = placed.stage.path().join(&f.relative);
        match body {
            Some(body) => std::fs::write(&file, body).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        placed.register(&format!("UPDATE file_assets SET state='{state}'"));
        placed.expected.assets[0].state = state.into();
        let result = placed.verify();
        if accepted {
            result.unwrap();
        } else {
            assert_eq!(
                result.unwrap_err(),
                "移動対象の管理ファイルと登録状態が一致しません",
                "{state} {body:?}"
            );
        }
        assert_eq!(std::fs::read(&file).ok().as_deref(), body);
    }
}

#[test]
fn placed_image_rejects_asset_paths_outside_their_meeting() {
    for (relative, reason) in [
        ("../foreign", "移動対象の相対パスが不正です"),
        ("meetings//audio.flac", "移動対象の相対パスが不正です"),
        (
            "models/model",
            "移動対象の管理ファイルが会議領域外を参照しています",
        ),
        (
            "meetings/wrong/audio.flac",
            "移動対象の管理ファイルが会議領域外を参照しています",
        ),
    ] {
        let f = Fixture::new();
        let mut placed = Placed::new(&f);
        placed.register(&format!(
            "UPDATE file_assets SET relative_path='{relative}'"
        ));
        placed.expected.assets[0].relative_path = relative.into();
        assert_eq!(placed.verify().unwrap_err(), reason, "{relative}");
    }
}

#[test]
fn placed_image_rejects_links_and_special_files_without_following_them() {
    let kinds: &[&str] = if cfg!(unix) {
        &["symlink", "hardlink", "directory-link", "fifo"]
    } else {
        &["symlink", "hardlink", "directory-link"]
    };
    for &kind in kinds {
        let f = Fixture::new();
        let placed = Placed::new(&f);
        let outside = f.storage.root.join("foreign-secret");
        std::fs::write(&outside, b"not meeting data").unwrap();
        let name = placed
            .stage
            .path()
            .join(format!("meetings/{}/unknown", f.meeting));
        match kind {
            "symlink" => {
                if !mon_native::test_support::symlink(&outside, &name) {
                    continue;
                }
            }
            "hardlink" => std::fs::hard_link(&outside, &name).unwrap(),
            "directory-link" => {
                if !mon_native::test_support::symlink(&f.storage.root, &name) {
                    continue;
                }
            }
            #[cfg(unix)]
            "fifo" => {
                use std::os::unix::ffi::OsStrExt;
                let path = std::ffi::CString::new(name.as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            }
            _ => unreachable!(),
        }
        assert_eq!(
            placed.verify().unwrap_err(),
            "移動対象のリンク・特殊ファイルは採用しません",
            "{kind}"
        );
        assert_eq!(std::fs::read(outside).unwrap(), b"not meeting data");
        assert!(std::fs::symlink_metadata(name).is_ok());
    }
}
