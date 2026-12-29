//! 現行の会議DB形式（schema 47）を判定する。発言に文字ごとの時刻の列と、中身を消した
//! 解析版の記録の表を足す。
//!
//! 時刻は、話者分離で発言を話者の交代の位置で分けるために使う（[`super::speaker_split`]）。
//! 記録は、最新ではない文字起こしの中身を消すために使う（[`super::superseded_transcripts`]）。
use super::{schema_40::Layout, schema_46, *};

pub(super) const PREVIOUS_VERSION: usize = schema_46::SCHEMA_VERSION;
/// `ALTER TABLE` が書く形のまま `schema.sql` に置く。移行したDBと新しいDBの定義が一致する。
pub(super) const CHAR_TIMES_COLUMN: &str = ", char_times BLOB";
/// 中身を消した解析版の記録の表。会議の削除では、解析版の行と一緒に消える。
pub(super) const REMOVALS_TABLE: &str = "analysis_content_removals";
const REMOVALS_BEGIN: &str = "CREATE TABLE analysis_content_removals (";
const REMOVALS_END: &str = "\n);\n\n";

/// schema 47 で足した表の定義だけ。
pub(super) fn removals_sql() -> &'static str {
    let sql = canonical_schema_sql();
    let start = sql.find(REMOVALS_BEGIN).expect("記録の表の開始位置");
    let end =
        sql[start..].find(REMOVALS_END).expect("記録の表の終了位置") + start + REMOVALS_END.len();
    &sql[start..end]
}

pub(super) fn checksum_for(layout: Layout) -> String {
    match layout {
        Layout::Lf => schema_checksum().to_owned(),
        Layout::Crlf => mon_core::hash::sha256_hex(current_sql(layout).as_bytes()),
    }
}

pub(super) fn current_sql(layout: Layout) -> String {
    layout.with_line_endings(canonical_schema_sql())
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

pub(super) fn verify_startup(db: &Connection) -> Result<(), Box<dyn Error>> {
    match current_layout(db) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<schema_40::UnsupportedSchema>() => {
            if schema_40::record(db)?.0 == PREVIOUS_VERSION as i64 {
                schema_46::verify_46(db).map(|_| ())
            } else {
                schema_46::verify_startup(db).map_err(|inner| {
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
        return schema_46::verify_readonly_previous(db);
    }
    if !db.query_row("PRAGMA query_only", [], |row| row.get::<_, bool>(0))? {
        return Err("旧会議DBの履歴確認には読み取り専用接続が必要です".into());
    }
    Ok((PREVIOUS_VERSION, schema_46::verify_46(db)?))
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    if current_layout(db).is_ok() {
        return Ok(());
    }
    schema_46::migrate(db)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if current_layout(&tx).is_ok() {
        return Ok(());
    }
    let layout = schema_46::verify_46(&tx)?;
    // 保存済みの発言は書き換えない。時刻のない発言（NULL）は、話者分離で分けない。
    tx.execute_batch(&format!(
        "ALTER TABLE utterances ADD COLUMN {};\n{}",
        CHAR_TIMES_COLUMN.trim_start_matches(", "),
        layout.with_line_endings(removals_sql())
    ))?;
    let updated = tx.execute(
        "UPDATE schema_migrations SET version=?1, checksum=?2, applied_at=?3 WHERE version=?4",
        params![
            SCHEMA_VERSION as i64,
            checksum_for(layout),
            now_ms()?,
            PREVIOUS_VERSION as i64
        ],
    )?;
    if updated != 1 {
        return Err("会議DBの形式版を更新できません".into());
    }
    schema_41::verify_objects(&tx, &current_sql(layout))?;
    tx.commit()?;
    Ok(())
}

/// 試験用のDBを、schema 46 の定義へ戻す。
#[cfg(test)]
pub(super) fn drop_schema_47(db: &Connection) {
    db.execute_batch(
        "ALTER TABLE utterances DROP COLUMN char_times;
         DROP TABLE analysis_content_removals;",
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database_46(layout: Layout) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&schema_46::current_sql(layout)).unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             INSERT INTO meetings(id,title,source_type,lifecycle,created_at,updated_at) VALUES('m','m','recording','draft',0,0);
             INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES('s','m','recording','system','{}','s',0,0);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO schema_migrations VALUES(46,?1,0)",
            [schema_45::checksum_for(layout)],
        )
        .unwrap();
        db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('t','m','s','processed','wav',16000,1,'ready',0,0)", []).unwrap();
        db.execute("INSERT INTO analysis_revisions(id,meeting_id,revision_no,origin,publication_state,audio_manifest_hash,profile_snapshot_json,config_json,content_hash,schema_version,created_at) VALUES('a','m',1,'engine','building',?1,'{}','{}',?1,1,0)", ["0".repeat(64)]).unwrap();
        db.execute("INSERT INTO utterances(id,meeting_id,analysis_revision_id,track_id,lineage_id,sequence,start_us,end_us,recognized_text,effective_text,attribution_state) VALUES('u','m','a','t','l',0,0,1,'発言','発言','unknown')", []).unwrap();
        db
    }

    fn objects_match(db: &Connection, layout: Layout) -> bool {
        schema_41::verify_objects(db, &current_sql(layout)).is_ok()
    }

    #[test]
    fn schema_46_databases_migrate_to_47_atomically_without_changing_saved_rows() {
        for layout in [Layout::Lf, Layout::Crlf] {
            assert_eq!(
                mon_core::hash::sha256_hex(schema_46::current_sql(layout).as_bytes()),
                schema_45::checksum_for(layout)
            );
            let mut db = database_46(layout);
            assert_eq!(schema_46::verify_46(&db).unwrap(), layout);
            assert!(current_layout(&db).is_err());
            verify_startup(&db).unwrap();
            db.execute_batch("PRAGMA query_only=1").unwrap();
            assert_eq!(
                verify_readonly_previous(&db).unwrap(),
                (PREVIOUS_VERSION, layout)
            );
            db.execute_batch("PRAGMA query_only=0").unwrap();

            // 形式版の更新が失敗したら、列の追加ごと巻き戻る。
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
            assert_eq!(schema_46::verify_46(&db).unwrap(), layout);

            migrate(&mut db).unwrap();
            migrate(&mut db).unwrap();
            assert_eq!(current_layout(&db).unwrap(), layout);
            verify_startup(&db).unwrap();
            assert!(objects_match(&db, layout));
            let (text, times): (String, Option<Vec<u8>>) = db
                .query_row(
                    "SELECT effective_text,char_times FROM utterances",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((text.as_str(), times), ("発言", None));
            // 旧アプリが使う判定では、移行後のDBは非対応になる。
            assert!(schema_46::current_layout(&db).is_err());
            assert!(schema_46::verify_startup(&db).is_err());
            // 試験用に戻したDBは、以前の版の定義と一致する。
            drop_schema_47(&db);
            schema_41::verify_objects(&db, &schema_46::current_sql(layout)).unwrap();
        }
    }

    #[test]
    fn fresh_databases_are_schema_47_and_newer_ones_are_refused() {
        let mut fresh = Connection::open_in_memory().unwrap();
        initialize_database(&mut fresh).unwrap();
        assert_eq!(current_layout(&fresh).unwrap(), Layout::Lf);
        fresh
            .execute("UPDATE schema_migrations SET version=48", [])
            .unwrap();
        let error = migrate(&mut fresh).unwrap_err().to_string();
        assert!(!error.is_empty());
        assert!(verify_startup(&fresh).is_err());
    }
}
