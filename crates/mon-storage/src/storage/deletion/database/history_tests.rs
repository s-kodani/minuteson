use super::*;
use crate::storage::{initialize_database, Storage};

fn database() -> Connection {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    initialize_database(&mut db).unwrap();
    db
}

fn empty_scope() -> Scope {
    let known = current_schema().unwrap();
    Scope {
        version: 1,
        meeting_id: uuid::Uuid::new_v4().to_string(),
        schema_hash: known.hash.clone(),
        tables: TARGETS
            .iter()
            .map(|(name, _)| Table {
                name: (*name).into(),
                rows: u64::from(*name == "meetings"),
                sha256: "a".repeat(64),
            })
            .collect(),
        maintenance_hash: "b".repeat(64),
    }
}

#[test]
fn history_schema_rejects_unknown_backward_or_truncated_scope_despite_rehashed_values() {
    let db = database();
    for change in 0..5 {
        let mut scope = empty_scope();
        match change {
            0 => scope.schema_hash = "a".repeat(64),
            1 => {
                scope.tables.remove(0);
            }
            2 => scope.tables.reverse(),
            3 => scope.tables[0].name = "app_settings".into(),
            _ => scope.tables.push(Table {
                name: "transcript_edit_recovery".into(),
                rows: 0,
                sha256: "a".repeat(64),
            }),
        }
        assert!(scope.validate_format(&db).is_err());
    }
}

#[test]
fn history_schema_never_trusts_matching_version_with_changed_structure_or_disabled_guards() {
    for change in 0..5 {
        let db = database();
        match change {
            0 => db
                .execute_batch("CREATE TABLE unknown_scope(body TEXT)")
                .unwrap(),
            1 => db
                .execute_batch("DROP TRIGGER maintenance_operation_fixed")
                .unwrap(),
            2 => db.execute_batch("PRAGMA foreign_keys=OFF").unwrap(),
            3 => {
                db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
                    .unwrap();
            }
            _ => {
                db.execute("UPDATE schema_migrations SET checksum=?1", ["a".repeat(64)])
                    .unwrap();
            }
        }
        assert!(trusted_schema(&db).is_err());
        assert!(empty_scope().validate_format(&db).is_err());
    }
    let db = database();
    db.execute_batch("DELETE FROM schema_migrations").unwrap();
    assert!(trusted_schema(&db).is_err());
}

#[test]
fn history_scope_absence_checks_new_rows_without_authorizing_their_deletion() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().to_owned()).unwrap();
    let meeting = storage
        .create_meeting("NEW ROWS MUST SURVIVE OLD CONSENT")
        .unwrap()
        .id;
    let mut scope = empty_scope();
    scope.schema_hash = "a".repeat(64);
    scope.meeting_id = meeting.clone();
    let mut db = storage.connection.lock().unwrap();
    assert!(
        verify_rows_absent(&db, &scope, &crate::storage::test_support::never_cancelled).is_err()
    );
    let tx = db.transaction().unwrap();
    assert!(
        erase_rows(&tx, &scope, &crate::storage::test_support::never_cancelled)
            .unwrap_err()
            .contains("現行形式")
    );
    tx.rollback().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM meetings WHERE id=?1",
            [meeting],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn legacy_meeting_vocabulary_scope_is_verified_before_migration() {
    use crate::storage::{current_schema, schema_40::Layout, schema_42};
    let mut db = Connection::open_in_memory().unwrap();
    let meeting = uuid::Uuid::new_v4().to_string();
    db.execute_batch(&schema_42::current_sql(Layout::Lf))
        .unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    db.execute(
        "INSERT INTO schema_migrations VALUES(42,?1,0)",
        [schema_42::checksum_for(Layout::Lf)],
    )
    .unwrap();
    db.execute("INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES(?1,'旧会議','draft',0,0)", [&meeting]).unwrap();
    db.execute(
        "INSERT INTO vocabulary_scopes VALUES('meeting:' || ?1,?1,?2,1,0)",
        params![meeting, "0".repeat(64)],
    )
    .unwrap();
    db.execute("INSERT INTO vocabulary_entries VALUES('term','meeting:' || ?1,0,'点検日',NULL,NULL,1,1,0,0)", [&meeting]).unwrap();
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    let check = crate::storage::test_support::never_cancelled;
    let saved = Scope::capture(&db, &meeting, "", &check).unwrap();
    assert!(saved
        .tables
        .iter()
        .any(|table| table.name == "vocabulary_entries" && table.rows == 1));
    db.execute_batch("PRAGMA query_only=OFF").unwrap();
    current_schema::migrate(&mut db).unwrap();
    let current = Scope::capture(&db, &meeting, "", &check).unwrap();
    assert!(saved.matches_current(&current));
    assert!(!current.matches_current(&saved));
}

#[test]
fn history_schema_refuses_fk_corruption_and_any_unknown_temp_object() {
    let db = database();
    db.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO restore_provenance VALUES('old','00000000-0000-0000-0000-000000000001','meetings','old','archive','','source','batch',0); PRAGMA foreign_keys=ON;").unwrap();
    assert!(trusted_schema(&db).is_err());
    let db = database();
    db.execute_batch("CREATE TEMP TABLE unknown_attention(id TEXT)")
        .unwrap();
    assert!(trusted_schema(&db).is_err());
}

#[test]
#[cfg(any(unix, windows))]
fn audio_use_refuses_a_missing_journal_in_old_and_current_databases() {
    let meeting = uuid::Uuid::new_v4().to_string();
    let db = database();
    db.execute_batch("DROP TABLE maintenance_operations")
        .unwrap();
    let before = schema(&db).unwrap();
    let error =
        crate::storage::deletion::audio::intent::removal::completion::deleted(&db, &meeting)
            .unwrap_err();
    assert!(error.contains("音声削除台帳が欠落"));
    assert_eq!(schema(&db).unwrap(), before);
}

/// 一覧の版の定義と版の記録だけを持つ、読み取り専用の空のDB。
fn listed_database(version: usize, sql: &str) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(sql).unwrap();
    db.execute(
        "INSERT INTO schema_migrations VALUES(?1,?2,0)",
        params![version as i64, digest(sql.as_bytes())],
    )
    .unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA query_only=ON")
        .unwrap();
    db
}

/// 削除の記録には定義の照合値を保存する。公開済みの形式の値が変わると、
/// 保存済みの記録を読めなくなる。
#[test]
fn history_schema_hashes_of_released_formats_are_unchanged() {
    use crate::storage::{schema_40::Layout, schema_sql, SCHEMAS};
    for schema in SCHEMAS {
        for (layout, expected) in [
            (
                Layout::Lf,
                "eb5c4351c8c71c77f8886d12a02780b6104d757272e82258f73d784c29866db8",
            ),
            (
                Layout::Crlf,
                "0642e88148f0d56153c5ef7059814408d98b3a3a3c4024c7aa5f8e3ed8e9e2c8",
            ),
        ] {
            let sql = schema_sql(schema.version, layout).unwrap();
            let db = listed_database(schema.version, &sql);
            assert_eq!(
                trusted_schema(&db).unwrap(),
                expected,
                "{} {layout:?}",
                schema.version
            );
        }
    }
}

#[test]
fn only_formats_with_vocabulary_tables_are_deleted_as_old_images() {
    use crate::storage::{schema_40::Layout, schema_sql, SCHEMAS, SCHEMA_VERSION};
    for schema in SCHEMAS {
        let sql = schema_sql(schema.version, Layout::Lf).unwrap();
        let db = listed_database(schema.version, &sql);
        assert_eq!(
            old_vocabulary_image(&db),
            sql.contains("CREATE TABLE vocabulary_entries"),
            "{}",
            schema.version
        );
    }
    // 一覧に足す前の新しい番号も、旧い形式とは見なさない。
    let sql = schema_sql(SCHEMA_VERSION, Layout::Lf).unwrap();
    let db = listed_database(SCHEMA_VERSION + 1, &sql);
    assert!(!old_vocabulary_image(&db));
}
