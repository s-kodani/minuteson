//! Additive publication of a sealed reconstruction. Not yet a UI controller.
//! A single mutex and IMMEDIATE transaction cover append and the
//! terminal batch state. Never execute SQL or overwrite files from an archive.
use super::*;
use ledger::{BatchPlan, BatchState};
use restore_fixed::workspace::seal::SealedWorkspace;
use restore_ids::RestoreIds;
use rusqlite::config::DbConfig;
use rusqlite::types::Value;
use rusqlite::TransactionBehavior;
use std::sync::{atomic::AtomicBool, Arc};

mod files;
pub(in crate::storage::backup) mod journal;
use files::Installed;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Publication {
    Published { meetings: usize },
    AlreadyPublished,
}

fn schema(db: &Connection) -> Result<Vec<(String, String, String)>, String> {
    db.prepare("SELECT type,name,sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY type,name")
        .map_err(|e|e.to_string())?.query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|e|e.to_string())?
        .collect::<Result<_,_>>().map_err(|e|e.to_string())
}

// Historical immutable children and edit chains cannot be recreated by ordinary
// worker INSERT order. Limit the trigger-free phase to portable-table inserts
// on this locked connection. Constraints and foreign keys stay enabled.
struct AppendOnly<'a> {
    db: &'a mut Connection,
    active: Arc<AtomicBool>,
}

impl<'a> AppendOnly<'a> {
    fn new(db: &'a mut Connection) -> Result<Self, String> {
        if !db
            .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
            .map_err(|e| e.to_string())?
        {
            return Err("保存先DBの制約が無効です".into());
        }
        let active = Arc::new(AtomicBool::new(false));
        let authorizing = active.clone();
        db.authorizer(Some(move |context: AuthContext<'_>| {
            if !authorizing.load(Ordering::Relaxed) {
                return Authorization::Allow;
            }
            match context.action {
                AuthAction::Insert { table_name }
                    if context.database_name == Some("main")
                        && (portable::TABLES.contains(&table_name)
                            || matches!(table_name, "tags" | "meeting_tags")) =>
                {
                    Authorization::Allow
                }
                AuthAction::Read { .. }
                | AuthAction::Select
                | AuthAction::Function { .. }
                | AuthAction::Recursive
                | AuthAction::Transaction {
                    operation: rusqlite::hooks::TransactionOperation::Rollback,
                } => Authorization::Allow,
                _ => Authorization::Deny,
            }
        }))
        .map_err(|e| e.to_string())?;
        Ok(Self { db, active })
    }

    fn connection(&self) -> &Connection {
        self.db
    }

    fn with_portable_inserts<T>(
        &self,
        run: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        self.db
            .set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
            .map_err(|e| e.to_string())?;
        self.db.flush_prepared_statement_cache();
        self.active.store(true, Ordering::Relaxed);
        let scope = PortableInserts(self);
        let result = run(self.db);
        scope.0.restore_triggers()?;
        result
    }

    fn restore_triggers(&self) -> Result<(), String> {
        if !self.active.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.db
            .set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, true)
            .map_err(|e| e.to_string())?;
        self.db.flush_prepared_statement_cache();
        self.active.store(false, Ordering::Relaxed);
        Ok(())
    }

    fn append(&self, source: &Connection, check: &impl Fn() -> bool) -> Result<(), String> {
        self.with_portable_inserts(|db| {
            append_portable(db, source, check)?;
            append_tags(db, source, check)
        })?;
        super::super::salvage_schema::append_meetings(self.db, source)
    }
}

struct PortableInserts<'a, 'db>(&'a AppendOnly<'db>);

impl Drop for PortableInserts<'_, '_> {
    fn drop(&mut self) {
        let _ = self.0.restore_triggers();
    }
}

impl Drop for AppendOnly<'_> {
    fn drop(&mut self) {
        // Retain the restrictive authorizer if restoring triggers fails.
        if self.restore_triggers().is_ok() {
            let _ = self
                .db
                .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        }
    }
}

fn append_portable(
    target: &Connection,
    source: &Connection,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    for table in portable::tables(source)? {
        check_cancelled(check)?;
        let columns = table
            .columns
            .iter()
            .map(|c| format!("\"{}\"", c.name))
            .collect::<Vec<_>>()
            .join(",");
        let mut query = source
            .prepare(&format!(
                "SELECT {columns} FROM \"{}\" ORDER BY rowid",
                table.name
            ))
            .map_err(|e| e.to_string())?;
        let mut rows = query.query([]).map_err(|e| e.to_string())?;
        let mut insert = target
            .prepare(&format!(
                "INSERT INTO \"{}\"({columns}) VALUES({})",
                table.name,
                vec!["?"; table.columns.len()].join(",")
            ))
            .map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            check_cancelled(check)?;
            let cells = (0..table.columns.len())
                .map(|i| row.get::<_, Value>(i))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            insert
                .execute(rusqlite::params_from_iter(cells))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// 復元した会議のタグを足す。同じタグが既にあれば既存の綴りに寄せ、無ければ作る。
/// タグの種類が上限を超えるときは、公開の全体を戻す。
fn append_tags(
    target: &Connection,
    source: &Connection,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    let mut tags = source
        .prepare("SELECT tag_key,name,created_at FROM tags ORDER BY tag_key")
        .map_err(|e| e.to_string())?;
    let mut rows = tags.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        check_cancelled(check)?;
        target
            .execute(
                "INSERT OR IGNORE INTO tags(tag_key,name,created_at) VALUES(?1,?2,?3)",
                params![
                    row.get::<_, String>(0).map_err(|e| e.to_string())?,
                    row.get::<_, String>(1).map_err(|e| e.to_string())?,
                    row.get::<_, i64>(2).map_err(|e| e.to_string())?
                ],
            )
            .map_err(|e| e.to_string())?;
    }
    let mut links = source
        .prepare(
            "SELECT meeting_id,tag_key,created_at FROM meeting_tags ORDER BY meeting_id,tag_key",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = links.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        check_cancelled(check)?;
        target
            .execute(
                "INSERT INTO meeting_tags(meeting_id,tag_key,created_at) VALUES(?1,?2,?3)",
                params![
                    row.get::<_, String>(0).map_err(|e| e.to_string())?,
                    row.get::<_, String>(1).map_err(|e| e.to_string())?,
                    row.get::<_, i64>(2).map_err(|e| e.to_string())?
                ],
            )
            .map_err(|e| e.to_string())?;
    }
    let total: i64 = target
        .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if total > super::super::meeting_tags::MAX_TAGS_TOTAL as i64 {
        return Err(format!(
            "タグの種類が上限（{}種類）を超えるため復元できません。使っていないタグを外してからやり直してください",
            super::super::meeting_tags::MAX_TAGS_TOTAL
        ));
    }
    Ok(())
}

impl Storage {
    pub(in crate::storage::backup) fn publish_restore(
        &self,
        sealed: &SealedWorkspace,
        ids: &RestoreIds<'_>,
        check: &impl Fn() -> bool,
    ) -> Result<Publication, String> {
        let result = self.publish_restore_inner(sealed, ids, None, check)?;
        if let Err(error) = self.prepare_preserved_voice_audio(None, check) {
            mon_core::observation::report_error("voice_audio", &error);
        }
        Ok(result)
    }

    pub(super) fn publish_restore_confirmed(
        &self,
        sealed: &SealedWorkspace,
        ids: &RestoreIds<'_>,
        confirmation: (u64, &str),
        check: &impl Fn() -> bool,
    ) -> Result<Publication, String> {
        let result = self.publish_restore_inner(sealed, ids, Some(confirmation), check)?;
        if let Err(error) = self.prepare_preserved_voice_audio(None, check) {
            mon_core::observation::report_error("voice_audio", &error);
        }
        Ok(result)
    }

    fn publish_restore_inner(
        &self,
        sealed: &SealedWorkspace,
        ids: &RestoreIds<'_>,
        confirmation: Option<(u64, &str)>,
        check: &impl Fn() -> bool,
    ) -> Result<Publication, String> {
        check_cancelled(check)?;
        #[cfg(not(any(unix, windows)))]
        if !ids.source().deleted_audio.is_empty() {
            return Err("Windowsの削除済み音声の追加復元は保留中です".into());
        }
        sealed.matches_ids(ids, check)?;
        // Maintenance is declared first and drops after the mutex/transaction.
        let maintenance = self.backup_maintenance()?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
            .map_err(|e| e.to_string())?;
        if !db
            .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
            .map_err(|e| e.to_string())?
            || schema(&db)? != schema(&portable::schema()?)?
        {
            return Err("保存先DBの表・索引・トリガーが信頼済み定義と一致しません".into());
        }
        validate_database(&mut db, check)?;
        if let Some(registry) = &self.scratch {
            let operation: Option<String> = db
                .query_row(
                    "SELECT id FROM maintenance_operations WHERE restore_batch_id=?1",
                    params![ids.batch_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(id) = operation {
                let evidence = journal::recovery_evidence(&db, &id)?;
                if registry.retained("restore_addition", &id, &evidence.intent_hash)? {
                    return Err("この復元操作は保持して確認済みです。新しい追加復元を明示して選択してください".into());
                }
            }
        }
        let plan = BatchPlan::new(ids, check)?;
        let mut tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        if plan.reserve(&mut tx, check)? == BatchState::Published {
            // A retry is terminal even if the restored meeting was since deleted.
            // Do not install anything in this branch.
            tx.rollback().map_err(|e| e.to_string())?;
            return Ok(Publication::AlreadyPublished);
        }
        sealed.verify(check)?;
        #[cfg(any(unix, windows))]
        let unavailable = if ids.source().deleted_audio.is_empty() {
            None
        } else {
            Some(super::restored_audio::Seed::prepare(sealed, ids, check)?)
        };
        ids.check_publication_destination(&tx, sealed.connection(), check)?;
        operations::validate_registry_addition(&tx, sealed.connection())?;
        let required = required_bytes(&tx, sealed, ids)?;
        if let Some((maximum_bytes, registry)) = confirmation {
            if super::super::voice::book_hash(&tx)? != registry
                || required
                    .checked_add(CAPACITY_RESERVE)
                    .ok_or("追加復元容量が範囲外です")?
                    > maximum_bytes
            {
                return Err(
                    "確認後に人物の登録または必要容量が変更されています。再確認してください".into(),
                );
            }
        }
        check_capacity(&self.root, required)?;
        let meetings = read_meetings(sealed.connection())?.len();
        // Persist stable IDs before installing files. Per-path ownership records
        // must be durable outside the later atomic publication transaction.
        tx.commit().map_err(|e| e.to_string())?;
        let append = AppendOnly::new(&mut db)?;
        let db = append.connection();
        let journal = journal::Journal::begin(db, &self.root, sealed, ids)?;
        let mut installed = Installed::prepare_recorded(&self.root, sealed, journal, check)?;
        let mut tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let operation = (|| {
            if plan.reserve(&mut tx, check)? != BatchState::Prepared {
                return Err("復元公開の状態が準備後に変化しています".into());
            }
            ids.check_publication_destination(&tx, sealed.connection(), check)?;
            tx.execute_batch("PRAGMA defer_foreign_keys=ON;")
                .map_err(|e| e.to_string())?;
            append.append(sealed.connection(), check)?;
            portable::validate_scopes(&tx)?;
            ledger::validate_provenance(&tx, check)?;
            if tx
                .prepare("PRAGMA foreign_key_check")
                .map_err(|e| e.to_string())?
                .query([])
                .map_err(|e| e.to_string())?
                .next()
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Err("追加復元の参照整合性が不正です".into());
            }
            if schema(&tx)? != schema(sealed.connection())? {
                return Err("追加復元後のDB定義が一致しません".into());
            }
            if !tx
                .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
                .map_err(|e| e.to_string())?
            {
                return Err("追加復元後のDB制約が変化しています".into());
            }
            installed.verify(check)?;
            sealed.verify(check)?;
            check_cancelled(check)?;
            let changed = tx.execute(
                "UPDATE restore_batches SET state='published',published_at=?1 WHERE batch_id=?2 AND state='prepared'",
                params![now_ms()?,ids.batch_id],
            ).map_err(|e|e.to_string())?;
            if changed != 1 {
                return Err("復元バッチの同時公開を確定できません".into());
            }
            installed.completed(&tx)?;
            #[cfg(any(unix, windows))]
            if let Some(seed) = &unavailable {
                crate::storage::deletion::audio::restored::retain(
                    &tx,
                    &self.managed_anchor,
                    seed,
                    check,
                )?;
            }
            #[cfg(any(unix, windows))]
            if let Some(seed) = &unavailable {
                crate::storage::deletion::audio::restored::verify_retained(
                    &tx,
                    &self.managed_anchor,
                    seed,
                    check,
                )?;
            }
            check_cancelled(check)?;
            Ok(())
        })();
        if let Err(error) = operation {
            if let Err(rollback) = tx.rollback() {
                installed.keep();
                maintenance.fail_closed();
                return Err(format!(
                    "追加復元の巻き戻し結果が未確定です。追加物を保持します: {error}; {rollback}"
                ));
            }
            return Err(error);
        }
        match tx.commit() {
            Ok(()) => {}
            Err(error) => {
                // Never remove assets if COMMIT's result is uncertain. A live
                // transaction or unreadable terminal state needs reopen/recovery.
                let state = db
                    .query_row(
                        "SELECT state FROM restore_batches WHERE batch_id=?1",
                        params![ids.batch_id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional();
                match state {
                    Ok(Some(state)) if state == "published" && db.is_autocommit() => {}
                    Ok(None) if db.is_autocommit() => return Err(error.to_string()),
                    Ok(Some(state)) if state == "prepared" && db.is_autocommit() => {
                        return Err(error.to_string());
                    }
                    _ => {
                        installed.keep();
                        maintenance.fail_closed();
                        return Err(format!(
                            "復元公開の結果が未確定です。追加物を保持し再確認が必要です: {error}"
                        ));
                    }
                }
            }
        }
        // No cancellation/error after commit may convert a success into cleanup.
        installed.keep();
        Ok(Publication::Published { meetings })
    }
}

pub(super) fn required_bytes(
    db: &Connection,
    sealed: &SealedWorkspace,
    ids: &RestoreIds<'_>,
) -> Result<u64, String> {
    let live_size: i64 = db
        .query_row(
            "SELECT page_count*page_size FROM pragma_page_count(),pragma_page_size()",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let metadata = metadata_bytes(ids)?;
    u64::try_from(live_size)
        .map_err(|_| "保存先DB容量が不正です")?
        .checked_mul(2)
        .and_then(|n| n.checked_add(sealed.required_bytes()))
        .and_then(|n| n.checked_add(metadata))
        .ok_or("追加復元容量が範囲外です".into())
}

// Include JSON overflow pages, indexes and commit/WAL copies conservatively.
// Budget the meeting list and native unavailable-audio receipts outside the seal.
fn metadata_bytes(ids: &RestoreIds<'_>) -> Result<u64, String> {
    let manifest = &ids.source().manifest;
    let json = serde_json::to_vec(&manifest.meetings).map_err(|e| e.to_string())?;
    (json.len() as u64)
        .checked_mul(8)
        .and_then(|n| {
            n.checked_add(
                (ids.source().deleted_audio.meetings().count() as u64).checked_mul(65_536 * 8)?,
            )
        })
        .ok_or("追加復元の付随情報の容量が範囲外です".into())
}

#[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
pub(super) mod tests;
