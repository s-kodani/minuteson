//! 会議のタグを追加する会議DBの移行。現行の会議DB形式（schema 44）を判定する。
use super::{schema_40::Layout, schema_43, *};

pub(super) const PREVIOUS_VERSION: usize = schema_43::SCHEMA_VERSION;

fn checksum_for(layout: Layout) -> String {
    match layout {
        Layout::Lf => schema_checksum().to_owned(),
        Layout::Crlf => mon_core::hash::sha256_hex(current_sql(layout).as_bytes()),
    }
}

pub(super) fn current_sql(layout: Layout) -> String {
    layout.with_line_endings(canonical_schema_sql())
}

/// schema 44 で足したタグの表と索引だけ。
fn tags_sql() -> &'static str {
    let sql = canonical_schema_sql();
    let start = sql.find(schema_43::TAGS_BEGIN).expect("タグの表の開始位置") + 1;
    let end = sql[start..]
        .find(schema_43::TAGS_END)
        .expect("タグの表の終了位置")
        + start
        + schema_43::TAGS_END.len();
    &sql[start..end]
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
    tx.execute_batch(&layout.with_line_endings(tags_sql()))?;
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

    #[test]
    fn fresh_databases_are_schema_44_and_older_or_newer_ones_are_refused() {
        let mut fresh = Connection::open_in_memory().unwrap();
        initialize_database(&mut fresh).unwrap();
        assert_eq!(current_layout(&fresh).unwrap(), Layout::Lf);
        assert_eq!(tag_objects(&fresh), 3);
        fresh
            .execute("UPDATE schema_migrations SET version=45", [])
            .unwrap();
        let error = migrate(&mut fresh).unwrap_err().to_string();
        assert!(!error.is_empty());
        assert!(verify_startup(&fresh).is_err());
    }
}
