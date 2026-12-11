//! 現行の会議DB形式（schema 46）を判定する。表の定義は schema 45 と同じで、形式版だけを上げる。
//!
//! schema 46 は、モデルの実行ファイルを持たない設定とジョブの固定条件を保存する。実行ファイルを
//! 必須とする旧アプリは、このDBを非対応の形式として開かず、データを書き換えない。
use super::{schema_40::Layout, schema_45, *};

pub(super) const PREVIOUS_VERSION: usize = schema_45::SCHEMA_VERSION;

pub(super) fn current_sql(layout: Layout) -> String {
    schema_45::current_sql(layout)
}

pub(super) fn current_layout(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let (version, checksum) = schema_40::record(db)?;
    if version == SCHEMA_VERSION as i64 {
        for layout in [Layout::Lf, Layout::Crlf] {
            if checksum == schema_45::checksum_for(layout) {
                return Ok(layout);
            }
        }
    }
    Err(schema_40::UnsupportedSchema(format!("非対応の会議DB形式です。元のデータを保持しています（記録された形式版: {version}、対応形式版: {SCHEMA_VERSION}）")).into())
}

pub(super) fn verify_startup(db: &Connection) -> Result<(), Box<dyn Error>> {
    match current_layout(db) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<schema_40::UnsupportedSchema>() => {
            if schema_40::record(db)?.0 == PREVIOUS_VERSION as i64 {
                schema_45::verify_45(db).map(|_| ())
            } else {
                schema_45::verify_startup(db).map_err(|inner| {
                    if inner.is::<schema_40::UnsupportedSchema>() {
                        error
                    } else {
                        inner
                    }
                })
            }
        }
        Err(error) => Err(error),
    }
}

/// 旧形式の会議DBの履歴を、読み取り専用の接続で確認する。
pub(super) fn verify_readonly_previous(db: &Connection) -> Result<(usize, Layout), Box<dyn Error>> {
    if schema_40::record(db)?.0 != PREVIOUS_VERSION as i64 {
        return schema_45::verify_readonly_previous(db);
    }
    if !db.query_row("PRAGMA query_only", [], |row| row.get::<_, bool>(0))? {
        return Err("旧会議DBの履歴確認には読み取り専用接続が必要です".into());
    }
    Ok((PREVIOUS_VERSION, schema_45::verify_45(db)?))
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    if current_layout(db).is_ok() {
        return Ok(());
    }
    schema_45::migrate(db)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if current_layout(&tx).is_ok() {
        return Ok(());
    }
    let layout = schema_45::verify_45(&tx)?;
    // 保存済みの行は書き換えない。実行ファイルを持つ旧い設定とジョブは、そのまま読む。
    let updated = tx.execute(
        "UPDATE schema_migrations SET version=?1, applied_at=?2 WHERE version=?3",
        params![SCHEMA_VERSION as i64, now_ms()?, PREVIOUS_VERSION as i64],
    )?;
    if updated != 1 {
        return Err("会議DBの形式版を更新できません".into());
    }
    schema_41::verify_objects(&tx, &current_sql(layout))?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database_45(layout: Layout) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&schema_45::current_sql(layout)).unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        db.execute(
            "INSERT INTO schema_migrations VALUES(45,?1,0)",
            [schema_45::checksum_for(layout)],
        )
        .unwrap();
        db
    }

    /// 実行ファイルを固定した条件を持つ、失敗した文字起こしジョブと設定。
    fn saved_rows(db: &Connection) {
        db.execute(
            "INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES('m','m','recorded',0,0)",
            [],
        )
        .unwrap();
        let parameters = r#"{"schemaVersion":4,"engine":{"executable":{"path":"C:\\models\\bin\\whisper-cli.exe"}}}"#;
        db.execute(
            "INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,attempt,completed_units,created_at,updated_at) VALUES('j','m','transcription','failed','j',?1,'{}',?2,?1,1,0,0,0)",
            params!["0".repeat(64), parameters],
        )
        .unwrap();
        db.execute(
            "INSERT INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES('whisper_profiles','{\"executablePath\":\"x\"}',?1,3,0)",
            ["0".repeat(64)],
        )
        .unwrap();
    }

    /// 移行で変えてはいけない、会議・ジョブ・設定の全行の全列。
    fn rows(db: &Connection) -> Vec<Vec<String>> {
        ["meetings", "processing_jobs", "app_settings"]
            .iter()
            .flat_map(|table| {
                let mut query = db
                    .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                    .unwrap();
                let columns = query.column_count();
                let rows = query
                    .query_map([], |row| {
                        (0..columns)
                            .map(|i| Ok(format!("{:?}", row.get_ref(i)?)))
                            .collect()
                    })
                    .unwrap();
                rows.collect::<Result<Vec<Vec<String>>, _>>().unwrap()
            })
            .collect()
    }

    #[test]
    fn schema_45_databases_migrate_to_46_atomically_without_changing_saved_rows() {
        for layout in [Layout::Lf, Layout::Crlf] {
            let mut db = database_45(layout);
            saved_rows(&db);
            let before = rows(&db);
            assert_eq!(before.len(), 3);
            assert_eq!(schema_45::verify_45(&db).unwrap(), layout);
            assert!(current_layout(&db).is_err());
            verify_startup(&db).unwrap();
            db.execute_batch("PRAGMA query_only=1").unwrap();
            assert_eq!(
                verify_readonly_previous(&db).unwrap(),
                (PREVIOUS_VERSION, layout)
            );
            db.execute_batch("PRAGMA query_only=0").unwrap();

            // 形式版の更新が失敗したら、旧形式のまま残る。
            db.authorizer(Some(
                |context: rusqlite::hooks::AuthContext<'_>| match context.action {
                    rusqlite::hooks::AuthAction::Update {
                        table_name: "schema_migrations",
                        ..
                    } => rusqlite::hooks::Authorization::Deny,
                    _ => rusqlite::hooks::Authorization::Allow,
                },
            ))
            .unwrap();
            assert!(migrate(&mut db).is_err());
            db.authorizer(
                None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>,
            )
            .unwrap();
            assert_eq!(schema_45::verify_45(&db).unwrap(), layout);

            migrate(&mut db).unwrap();
            migrate(&mut db).unwrap();
            assert_eq!(current_layout(&db).unwrap(), layout);
            verify_startup(&db).unwrap();
            assert_eq!(rows(&db), before);
            // 旧アプリが使う判定では、移行後のDBは非対応になる。
            assert!(schema_45::current_layout(&db).is_err());
            assert!(schema_45::verify_startup(&db).is_err());
        }
    }

    #[test]
    fn fresh_databases_are_schema_46_and_newer_ones_are_refused() {
        let mut fresh = Connection::open_in_memory().unwrap();
        initialize_database(&mut fresh).unwrap();
        assert_eq!(current_layout(&fresh).unwrap(), Layout::Lf);
        fresh
            .execute("UPDATE schema_migrations SET version=47", [])
            .unwrap();
        let error = migrate(&mut fresh).unwrap_err().to_string();
        assert!(!error.is_empty());
        assert!(verify_startup(&fresh).is_err());
    }
}
