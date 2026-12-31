//! 会議のタグを追加する会議DBの移行。旧DBと旧バックアップの受け入れに使う。
use super::{schema_40::Layout, schema_43, *};

pub(super) const PREVIOUS_VERSION: usize = schema_43::SCHEMA_VERSION;
/// この版の会議DB形式。現行は schema_45 が受け持つ。
pub(super) const SCHEMA_VERSION: usize = 44;
const LF_CHECKSUM: &str = "600edd6e59315c6ba175f6b058816b0efccb50c2665042341fd5afe673b0b855";
const CRLF_CHECKSUM: &str = "09bcbd37a1d26db20b6534f9fc84d4555e490802ee8463020e2ff002f7ffac88";
/// schema 45 で緩めた、解析工程の段階ごとの必須ジョブの制約。
const CURRENT_FLOW_CHECKS: &str = "    CHECK(stage != 'review' OR transcription_job_id IS NOT NULL OR diarization_job_id IS NOT NULL)
";
const PREVIOUS_FLOW_CHECKS: &str =
    "    CHECK(stage NOT IN ('diarization','review') OR transcription_job_id IS NOT NULL),
    CHECK(stage != 'review' OR diarization_job_id IS NOT NULL)
";

/// schema 45 の定義の解析工程の制約を、schema 44 のものへ戻したもの。
pub(super) fn schema_44_sql() -> String {
    let sql = super::schema_45::schema_45_sql();
    assert!(sql.contains(CURRENT_FLOW_CHECKS), "解析工程の制約の位置");
    sql.replacen(CURRENT_FLOW_CHECKS, PREVIOUS_FLOW_CHECKS, 1)
}

pub(super) fn checksum_for(layout: Layout) -> String {
    match layout {
        Layout::Lf => LF_CHECKSUM.to_owned(),
        Layout::Crlf => CRLF_CHECKSUM.to_owned(),
    }
}

pub(super) fn current_sql(layout: Layout) -> String {
    layout.with_line_endings(&schema_44_sql())
}

/// schema 44 で足したタグの表と索引だけ。
fn tags_sql() -> String {
    let sql = super::schema_47::current_sql(Layout::Lf);
    let start = sql.find(schema_43::TAGS_BEGIN).expect("タグの表の開始位置") + 1;
    let end = sql[start..]
        .find(schema_43::TAGS_END)
        .expect("タグの表の終了位置")
        + start
        + schema_43::TAGS_END.len();
    sql[start..end].to_owned()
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

/// 検証済みの schema 44 の会議DB。schema 45 への移行元と、旧DBの読み取りに使う。
pub(super) fn verify_44(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let layout = current_layout(db)?;
    let sql = current_sql(layout);
    if mon_core::hash::sha256_hex(sql.as_bytes()) != checksum_for(layout) {
        return Err("schema 44 のSQL定義が固定チェックサムと一致しません".into());
    }
    schema_41::verify_objects(db, &sql)?;
    Ok(layout)
}

pub(super) fn verify_startup(db: &Connection) -> Result<(), Box<dyn Error>> {
    match current_layout(db) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<schema_40::UnsupportedSchema>() => {
            if schema_40::record(db)?.0 == PREVIOUS_VERSION as i64 {
                schema_43::verify_43(db).map(|_| ())
            } else {
                schema_43::verify_startup(db).map_err(|inner| {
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
        return schema_43::verify_readonly_previous(db);
    }
    if !db.query_row("PRAGMA query_only", [], |row| row.get::<_, bool>(0))? {
        return Err("旧会議DBの履歴確認には読み取り専用接続が必要です".into());
    }
    Ok((PREVIOUS_VERSION, schema_43::verify_43(db)?))
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    if current_layout(db).is_ok() {
        return Ok(());
    }
    schema_43::migrate(db)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if current_layout(&tx).is_ok() {
        return Ok(());
    }
    let layout = schema_43::verify_43(&tx)?;
    tx.execute_batch(&layout.with_line_endings(&tags_sql()))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tag_objects(db: &Connection) -> i64 {
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name IN ('tags','meeting_tags','meeting_tags_by_tag')",
            [],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn schema_43_definition_is_reproduced_from_the_current_one() {
        let lf = schema_43::current_sql(Layout::Lf);
        let crlf = schema_43::current_sql(Layout::Crlf);
        assert_eq!(
            mon_core::hash::sha256_hex(lf.as_bytes()),
            schema_43::checksum_for(Layout::Lf)
        );
        assert_eq!(
            mon_core::hash::sha256_hex(crlf.as_bytes()),
            schema_43::checksum_for(Layout::Crlf)
        );
        assert!(!lf.contains("meeting_tags") && current_sql(Layout::Lf).contains("meeting_tags"));
        assert!(
            tags_sql().starts_with("-- schema 44 meeting_tags: begin")
                && tags_sql().ends_with("-- schema 44 meeting_tags: end\n")
        );
    }

    #[test]
    fn schema_43_databases_migrate_to_44_atomically_in_both_layouts() {
        for layout in [Layout::Lf, Layout::Crlf] {
            let mut db = Connection::open_in_memory().unwrap();
            db.execute_batch(&schema_43::current_sql(layout)).unwrap();
            db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
            db.execute(
                "INSERT INTO schema_migrations VALUES(43,?1,0)",
                [schema_43::checksum_for(layout)],
            )
            .unwrap();
            db.execute("INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES('m','既存の会議','draft',0,0)", []).unwrap();
            db.query_row("PRAGMA query_only=1", [], |_| Ok(())).ok();
            assert_eq!(schema_43::verify_43(&db).unwrap(), layout);
            db.execute_batch("PRAGMA query_only=0").unwrap();
            assert!(current_layout(&db).is_err());
            verify_startup(&db).unwrap();

            // 形式版の更新が失敗したら、表の追加ごと巻き戻る。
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
            assert_eq!(tag_objects(&db), 0);
            assert_eq!(schema_43::verify_43(&db).unwrap(), layout);

            migrate(&mut db).unwrap();
            migrate(&mut db).unwrap();
            assert_eq!(current_layout(&db).unwrap(), layout);
            verify_startup(&db).unwrap();
            assert_eq!(tag_objects(&db), 3);
            assert_eq!(
                db.query_row("SELECT title FROM meetings WHERE id='m'", [], |r| r
                    .get::<_, String>(0))
                    .unwrap(),
                "既存の会議"
            );
        }
    }
}
