//! 文字起こしのジョブ形式を追加する会議DBの移行。
use super::{schema_40::Layout, *};

pub(super) const PREVIOUS_VERSION: usize = 41;
const SCHEMA_VERSION: usize = super::schema_43::PREVIOUS_VERSION;
const TRIGGER: &str = "current_job_format";
const V4_CONDITION: &str =
    "WHEN (NEW.kind='transcription' AND json_extract(NEW.parameters_json,'$.schemaVersion') IS NOT 4)";

pub(super) fn job_format_trigger(sql: &str) -> &str {
    let start = sql
        .find("CREATE TRIGGER current_job_format BEFORE INSERT ON processing_jobs")
        .expect("ジョブ形式保護のSQL定義");
    let end = sql[start..]
        .find("BEGIN SELECT RAISE(ABORT, 'unsupported processing job format'); END;")
        .expect("ジョブ形式保護のSQL終端")
        + "BEGIN SELECT RAISE(ABORT, 'unsupported processing job format'); END;".len();
    &sql[start..start + end]
}

pub(super) fn schema_41_sql() -> String {
    let sql = schema_43::schema_42_sql();
    let trigger = job_format_trigger(&sql);
    let start = trigger.find("WHEN ").expect("ジョブ形式保護の条件");
    let end = trigger
        .find("\n OR (NEW.kind='diarization'")
        .expect("話者分離のジョブ形式保護");
    sql.replacen(&trigger[start..end], V4_CONDITION, 1)
}

pub(super) fn current_sql(layout: Layout) -> String {
    layout.with_line_endings(&schema_43::schema_42_sql())
}

pub(super) fn checksum_for(layout: Layout) -> String {
    match layout {
        Layout::Lf => "682d519b86983c45bcf8291590c829cdf04e92ea8050a2bcf24f4be9736a8f25".into(),
        Layout::Crlf => "30cd5d99d6a3881a7f4d2f3d79f12ae634c6b1e482270aa02e4c98feb5b16030".into(),
    }
}

pub(super) fn current_layout(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let (version, checksum) = schema_40::record(db)?;
    if version == SCHEMA_VERSION as i64 {
        for layout in [Layout::Lf, Layout::Crlf] {
            if checksum == checksum_for(layout) {
                return Ok(layout);
            }
        }
    }
    Err(schema_40::UnsupportedSchema(format!("非対応の会議DB形式です。元のデータを保持しています（記録された形式版: {version}、対応形式版: {SCHEMA_VERSION}）")).into())
}

fn verify_41(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let layout = schema_41::current_layout(db)?;
    let sql = schema_41::current_sql(layout);
    if mon_core::hash::sha256_hex(sql.as_bytes()) != schema_41::checksum_for(layout) {
        return Err("schema 41 のSQL定義が固定チェックサムと一致しません".into());
    }
    schema_41::verify_objects(db, &sql)?;
    Ok(layout)
}

pub(super) fn verify_startup(db: &Connection) -> Result<(), Box<dyn Error>> {
    match current_layout(db) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<schema_40::UnsupportedSchema>() => {
            match schema_40::record(db)?.0 {
                version if version == PREVIOUS_VERSION as i64 => verify_41(db).map(|_| ()),
                39 | 40 => schema_41::verify_startup(db),
                _ => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

pub(super) fn verify_readonly_previous(db: &Connection) -> Result<(usize, Layout), Box<dyn Error>> {
    if schema_40::record(db)?.0 != PREVIOUS_VERSION as i64 {
        return schema_41::verify_readonly_previous(db);
    }
    if !db.query_row("PRAGMA query_only", [], |row| row.get::<_, bool>(0))? {
        return Err("旧会議DBの履歴確認には読み取り専用接続が必要です".into());
    }
    Ok((PREVIOUS_VERSION, verify_41(db)?))
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    if current_layout(db).is_ok() {
        return Ok(());
    }
    if matches!(schema_40::record(db)?.0, 39 | 40) {
        schema_41::migrate(db)?;
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if current_layout(&tx).is_ok() {
        return Ok(());
    }
    let layout = verify_41(&tx)?;
    tx.execute_batch(&format!("DROP TRIGGER {TRIGGER};"))?;
    let sql = current_sql(layout);
    tx.execute_batch(job_format_trigger(&sql))?;
    tx.execute(
        "UPDATE schema_migrations SET version=?1, checksum=?2, applied_at=?3 WHERE version=?4",
        params![
            SCHEMA_VERSION as i64,
            checksum_for(layout),
            now_ms()?,
            PREVIOUS_VERSION as i64
        ],
    )?;
    schema_41::verify_objects(&tx, &sql)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    fn insert_job(db: &Connection, id: &str, parameters: &str) -> rusqlite::Result<()> {
        let hash = "a".repeat(64);
        db.execute(
            "INSERT INTO processing_jobs (id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,total_units,created_at,updated_at) VALUES(?1,'meeting','transcription','queued',?1,?2,'{}',?3,?2,2,0,0)",
            params![id, hash, parameters],
        )?;
        Ok(())
    }

    #[test]
    fn schema_42_only_admits_named_v5_modes_and_preserves_v4() {
        let v4 = r#"{"schemaVersion":4,"units":[1,2]}"#;
        let whisper = r#"{"schemaVersion":5,"mode":"whisperWholeInput"}"#;
        let reazon = r#"{"schemaVersion":5,"mode":"reazonSpeechContinuousVad"}"#;
        for layout in [Layout::Lf, Layout::Crlf] {
            let mut db = Connection::open_in_memory().unwrap();
            db.execute_batch(&schema_41::current_sql(layout)).unwrap();
            db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
            db.execute(
                "INSERT INTO schema_migrations VALUES(41,?1,0)",
                [schema_41::checksum_for(layout)],
            )
            .unwrap();
            db.execute("INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES('meeting','保存済み会議','draft',0,0)", []).unwrap();
            insert_job(&db, "old", v4).unwrap();
            db.execute_batch("UPDATE processing_jobs SET state='paused',completed_units=1,pause_reason='recording' WHERE id='old'; INSERT INTO job_checkpoints (id,job_id,sequence,completed_units,checkpoint_json,checkpoint_hash,created_at) VALUES('checkpoint','old',1,1,'{}',printf('%064d',1),0);").unwrap();
            assert!(insert_job(&db, "old-rejects-v5", whisper).is_err());
            let objects_before = schema_40::objects(&db).unwrap();
            assert!(verify_readonly_previous(&db).is_err());
            db.execute_batch("PRAGMA query_only=ON").unwrap();
            assert_eq!(verify_readonly_previous(&db).unwrap(), (41, layout));
            let history_hash = deletion::database::trusted_schema(&db).unwrap();
            db.execute_batch("PRAGMA query_only=OFF").unwrap();
            verify_startup(&db).unwrap();

            db.authorizer(Some(|context: AuthContext<'_>| match context.action {
                AuthAction::Update {
                    table_name: "schema_migrations",
                    ..
                } => Authorization::Deny,
                _ => Authorization::Allow,
            }))
            .unwrap();
            assert!(migrate(&mut db).is_err());
            db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
                .unwrap();
            assert_eq!(verify_41(&db).unwrap(), layout);
            assert_eq!(schema_40::objects(&db).unwrap(), objects_before);

            migrate(&mut db).unwrap();
            assert_eq!(current_layout(&db).unwrap(), layout);
            db.execute_batch("PRAGMA query_only=ON").unwrap();
            assert_eq!(
                deletion::database::trusted_schema(&db).unwrap(),
                history_hash
            );
            db.execute_batch("PRAGMA query_only=OFF").unwrap();
            let database_after = schema_40::objects(&db).unwrap();
            let migration_after = schema_40::record(&db).unwrap();
            assert!(schema_41::verify_startup(&db)
                .unwrap_err()
                .to_string()
                .contains("元のデータを保持しています"));
            assert!(schema_41::migrate(&mut db).is_err());
            migrate(&mut db).unwrap();
            assert_eq!(schema_40::objects(&db).unwrap(), database_after);
            assert_eq!(schema_40::record(&db).unwrap(), migration_after);
            let saved: (String, String, String, i64) = db.query_row(
                "SELECT p.parameters_json,p.state,c.checkpoint_json,c.completed_units FROM processing_jobs p JOIN job_checkpoints c ON p.id=c.job_id WHERE p.id='old'",
                [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).unwrap();
            assert_eq!(saved, (v4.into(), "paused".into(), "{}".into(), 1));
            insert_job(&db, "new-v4", v4).unwrap();
            insert_job(&db, "new-whisper", whisper).unwrap();
            insert_job(&db, "new-reazon", reazon).unwrap();
            for payload in [
                r#"{"schemaVersion":5}"#,
                r#"{"schemaVersion":5,"mode":null}"#,
                r#"{"schemaVersion":5,"mode":"other"}"#,
                r#"{"schemaVersion":5,"mode":["whisperWholeInput"]}"#,
                r#"{"schemaVersion":5.0,"mode":"whisperWholeInput"}"#,
                r#"{"schemaVersion":6,"mode":"whisperWholeInput"}"#,
            ] {
                assert!(insert_job(&db, "invalid", payload)
                    .unwrap_err()
                    .to_string()
                    .contains("unsupported processing job format"));
            }
        }
    }
}
