//! 文字起こしと話者分離を別々の工程にする会議DBの移行。旧DBと旧バックアップの受け入れに使う。
use super::{schema_40::Layout, schema_44, *};

pub(super) const PREVIOUS_VERSION: usize = schema_44::SCHEMA_VERSION;
/// この版の会議DB形式。
pub(super) const SCHEMA_VERSION: usize = 45;

const LF_CHECKSUM: &str = "2774e82f959887bead4567833ad7a30d31d43e3f4b5365af9f87bba4d8f1da66";
const CRLF_CHECKSUM: &str = "5a265859f3835261e9a38e435c0d00004944cad60de2edeb3fdd374347a2663c";

/// schema 47 の定義から、schema 47 で足した文字ごとの時刻の列と、中身を消した記録の表を除いたもの。
pub(super) fn schema_45_sql() -> String {
    let sql = schema_47::current_sql(Layout::Lf);
    assert_eq!(
        sql.matches(schema_47::CHAR_TIMES_COLUMN).count(),
        1,
        "文字ごとの時刻の列の位置"
    );
    sql.replacen(schema_47::CHAR_TIMES_COLUMN, "", 1)
        .replacen(&schema_47::removals_sql(), "", 1)
}

pub(super) fn checksum_for(layout: Layout) -> String {
    match layout {
        Layout::Lf => LF_CHECKSUM.to_owned(),
        Layout::Crlf => CRLF_CHECKSUM.to_owned(),
    }
}

pub(super) fn current_sql(layout: Layout) -> String {
    layout.with_line_endings(&schema_45_sql())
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

/// 検証済みの schema 45 の会議DB。schema 46 への移行元と、旧DBの読み取りに使う。
pub(super) fn verify_45(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let layout = current_layout(db)?;
    schema_41::verify_objects(db, &current_sql(layout))?;
    Ok(layout)
}

pub(super) fn verify_startup(db: &Connection) -> Result<(), Box<dyn Error>> {
    match current_layout(db) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<schema_40::UnsupportedSchema>() => {
            if schema_40::record(db)?.0 == PREVIOUS_VERSION as i64 {
                schema_44::verify_44(db).map(|_| ())
            } else {
                schema_44::verify_startup(db).map_err(|inner| {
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
        return schema_44::verify_readonly_previous(db);
    }
    if !db.query_row("PRAGMA query_only", [], |row| row.get::<_, bool>(0))? {
        return Err("旧会議DBの履歴確認には読み取り専用接続が必要です".into());
    }
    Ok((PREVIOUS_VERSION, schema_44::verify_44(db)?))
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    if current_layout(db).is_ok() {
        return Ok(());
    }
    schema_44::migrate(db)?;
    // 表を作り直す間も、ほかの表のトリガーが参照する analysis_flows の名前を書き換えない。
    db.execute_batch("PRAGMA legacy_alter_table=ON")?;
    let result = rebuild_analysis_flows(db);
    db.execute_batch("PRAGMA legacy_alter_table=OFF")?;
    result
}

fn rebuild_analysis_flows(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if current_layout(&tx).is_ok() {
        return Ok(());
    }
    let layout = schema_44::verify_44(&tx)?;
    // 行の内容は変えない。未完了の削除の記録は、同意の時点の工程の行を照合する。
    replace_flow_table(&tx, &current_sql(layout), layout)?;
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

/// 解析工程の表とそのトリガーを `sql` の定義へ作り直し、行を移す。ほかの表のトリガーが
/// 参照する名前を保つため、呼び出し側は legacy_alter_table を有効にする。
pub(super) fn replace_flow_table(
    db: &Connection,
    sql: &str,
    layout: Layout,
) -> Result<(), Box<dyn Error>> {
    let statement = |start: &str, end: &str| -> Result<&str, Box<dyn Error>> {
        let from = sql.find(start).ok_or("文の開始位置がありません")?;
        let end = layout.with_line_endings(end);
        let to = sql[from..].find(&end).ok_or("文の終了位置がありません")? + from + end.len();
        Ok(&sql[from..to])
    };
    let columns = "id,meeting_id,stage,plan_json,plan_hash,transcription_job_id,diarization_job_id,error_message,lock_version,created_at,updated_at";
    db.execute_batch("ALTER TABLE analysis_flows RENAME TO analysis_flows_replaced")?;
    db.execute_batch(statement("CREATE TABLE analysis_flows (", "\n);")?)?;
    db.execute_batch(&format!(
        "INSERT INTO analysis_flows({columns}) SELECT {columns} FROM analysis_flows_replaced;
         DROP TABLE analysis_flows_replaced;"
    ))?;
    for trigger in ["analysis_flow_job_scope", "analysis_flow_plan_fixed"] {
        db.execute_batch(statement(&format!("CREATE TRIGGER {trigger} "), "END;")?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database_44(layout: Layout) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&schema_44::current_sql(layout)).unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        db.execute(
            "INSERT INTO schema_migrations VALUES(44,?1,0)",
            [schema_44::checksum_for(layout)],
        )
        .unwrap();
        db
    }

    /// 会議・ジョブ・工程の最小の行。ジョブの固定条件の中身はこの移行の判定に使わない。
    fn flow(db: &Connection, name: &str, stage: &str, diarization: Option<&str>, replace: bool) {
        db.execute(
            "INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES(?1,?1,'recorded',0,0)",
            [name],
        )
        .unwrap();
        let job = |kind: &str, state: &str| {
            let id = format!("{name}-{kind}");
            let parameters = if kind == "transcription" {
                r#"{"schemaVersion":5,"mode":"whisperWholeInput"}"#
            } else {
                r#"{"schemaVersion":3}"#
            };
            db.execute(
                "INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,attempt,completed_units,created_at,updated_at) VALUES(?1,?2,?3,?4,?1,?5,'{}',?6,?5,1,0,0,0)",
                params![id, name, kind, state, "0".repeat(64), parameters],
            )
            .unwrap();
            id
        };
        let transcription = job("transcription", "succeeded");
        let diarization = diarization.map(|state| job("diarization", state));
        let plan = if replace {
            r#"{"replacement":{"analysisId":"a"}}"#
        } else {
            "{}"
        };
        db.execute(
            "INSERT INTO analysis_flows(id,meeting_id,stage,plan_json,plan_hash,transcription_job_id,diarization_job_id,error_message,created_at,updated_at) VALUES(?1,?1,?2,?3,?4,?5,?6,'以前の案内',0,0)",
            params![name, stage, plan, "0".repeat(64), transcription, diarization],
        )
        .unwrap();
    }

    /// 解析工程の全行の全列。削除の記録は行の内容を照合するため、移行で変えない。
    fn rows(db: &Connection) -> Vec<Vec<String>> {
        let mut query = db
            .prepare("SELECT * FROM analysis_flows ORDER BY id")
            .unwrap();
        let columns = query.column_count();
        let rows = query
            .query_map([], |row| {
                (0..columns)
                    .map(|i| Ok(format!("{:?}", row.get_ref(i)?)))
                    .collect()
            })
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn schema_44_definition_is_reproduced_from_the_current_one() {
        for layout in [Layout::Lf, Layout::Crlf] {
            assert_eq!(
                mon_core::hash::sha256_hex(schema_44::current_sql(layout).as_bytes()),
                schema_44::checksum_for(layout)
            );
        }
        assert_ne!(schema_44::current_sql(Layout::Lf), current_sql(Layout::Lf));
    }

    #[test]
    fn schema_44_databases_migrate_to_45_atomically_without_changing_flow_rows() {
        for layout in [Layout::Lf, Layout::Crlf] {
            let mut db = database_44(layout);
            flow(&db, "handoff", "attention", None, false);
            flow(&db, "pending-handoff", "diarization", None, false);
            flow(&db, "failed", "attention", Some("failed"), false);
            flow(&db, "running", "diarization", Some("running"), true);
            let before = rows(&db);
            db.query_row("PRAGMA query_only=1", [], |_| Ok(())).ok();
            assert_eq!(schema_44::verify_44(&db).unwrap(), layout);
            db.execute_batch("PRAGMA query_only=0").unwrap();
            assert!(current_layout(&db).is_err());
            verify_startup(&db).unwrap();

            // 形式版の更新が失敗したら、表の作り直しごと巻き戻る。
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
            assert_eq!(schema_44::verify_44(&db).unwrap(), layout);

            migrate(&mut db).unwrap();
            migrate(&mut db).unwrap();
            assert_eq!(current_layout(&db).unwrap(), layout);
            verify_startup(&db).unwrap();
            assert_eq!(rows(&db), before);
            // 作り直した表でも、固定条件を守るトリガーが働く。
            assert!(db
                .execute("UPDATE analysis_flows SET plan_json='{\"x\":1}'", [])
                .is_err());
            // 文字起こしだけ・話者分離だけの完了を保存できる。
            db.execute(
                "UPDATE analysis_flows SET stage='review' WHERE id='handoff'",
                [],
            )
            .unwrap();
            db.execute(
                "UPDATE analysis_flows SET stage='diarization',transcription_job_id=NULL WHERE id='running'",
                [],
            )
            .unwrap();
            assert!(db
                .execute(
                    "UPDATE analysis_flows SET stage='review',transcription_job_id=NULL WHERE id='pending-handoff'",
                    [],
                )
                .is_err());
        }
    }
}
