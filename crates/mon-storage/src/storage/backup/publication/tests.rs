use super::*;
use restore_fixed::FixedData;
use restore_ids::BatchPreparation;
#[cfg(test)]
use std::cell::Cell;

pub(super) struct Fixture {
    pub(super) source: archive::VerifiedArchive,
    pub(super) target: Storage,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    pub(super) output: tempfile::TempDir,
    pub(super) target_root: tempfile::TempDir,
}
pub(super) fn fixture() -> Fixture {
    static ARCHIVE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("source.monbackup");
    archive::tests::cached_archive(&ARCHIVE, &path, |source_storage| {
        let first = archive::tests::meeting(source_storage, "source-one");
        let mut draft = source_storage
            .load_transcript_draft(&first)
            .unwrap()
            .unwrap();
        draft.payload.schema_version = crate::current_formats::TRANSCRIPT_DRAFT;
        draft
            .payload
            .manual_speakers
            .push(crate::storage::drafts::ManualSpeaker {
                id: format!("manual:{}", Uuid::new_v4()),
                label: "復元用手動話者".into(),
            });
        source_storage
            .save_transcript_draft(&draft.id, draft.lock_version, draft.payload)
            .unwrap();
        archive::tests::meeting(source_storage, "source-two");
    });
    let source = archive::read(
        &mut File::open(path).unwrap(),
        output.path(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    archive::tests::meeting(&target, "existing");
    Fixture {
        output,
        source,
        target_root,
        target,
    }
}
pub(super) fn ids<'a>(f: &'a Fixture, batch: &str) -> RestoreIds<'a> {
    let ids = match RestoreIds::prepare_for_batch(
        &f.source,
        f.output.path(),
        batch,
        &f.target.connection.lock().unwrap(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
    {
        BatchPreparation::Pending(ids) => ids,
        _ => panic!("unexpected published"),
    };
    let mut db = f.target.connection.lock().unwrap();
    let mut tx = db.transaction().unwrap();
    BatchPlan::new(&ids, &crate::storage::test_support::never_cancelled)
        .unwrap()
        .reserve(&mut tx, &crate::storage::test_support::never_cancelled)
        .unwrap();
    tx.commit().unwrap();
    ids
}
pub(super) fn sealed(f: &Fixture, ids: &RestoreIds<'_>) -> SealedWorkspace {
    let fixed = FixedData::new(
        ids,
        f.output.path(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    SealedWorkspace::prepare(
        &fixed,
        f.output.path(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
}
fn dump(db: &Connection, table: &str) -> Vec<Vec<Value>> {
    let mut query = db
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .unwrap();
    let count = query.column_count();
    query
        .query_map([], |r| (0..count).map(|i| r.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
pub(in crate::storage::backup) fn all_rows(db: &Connection) -> Vec<Vec<Vec<Value>>> {
    portable::TABLES
        .iter()
        .chain(["app_settings", "restore_batches", "restore_identity_maps"].iter())
        .chain(crate::storage::model_metadata::TABLES.iter())
        .map(|table| dump(db, table))
        .collect()
}
fn triggers_enabled(target: &Storage) {
    let db = target.connection.lock().unwrap();
    assert!(db
        .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
        .unwrap());
    assert!(db
        .execute(
            "UPDATE analysis_revisions SET config_json='{}' WHERE publication_state='committed'",
            []
        )
        .is_err());
}
#[test]
fn restore_publication_adds_sealed_meetings_files_atomically_and_retries_once() {
    let f = fixture();
    let batch = Uuid::new_v4().to_string();
    let ids = ids(&f, &batch);
    let sealed = sealed(&f, &ids);
    let old = all_rows(&f.target.connection.lock().unwrap());
    let old_schema = schema(&f.target.connection.lock().unwrap()).unwrap();
    let result = f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
    let Publication::Published { meetings } = result else {
        panic!("not published")
    };
    assert_eq!(meetings, 2);
    assert_eq!(f.target.list_meetings().unwrap().len(), 3);
    {
        let mut db = f.target.connection.lock().unwrap();
        validate_database(&mut db, &crate::storage::test_support::never_cancelled).unwrap();
        assert_eq!(schema(&db).unwrap(), old_schema);
        for (index, table) in portable::TABLES.iter().enumerate() {
            assert!(
                dump(&db, table).starts_with(&old[index]),
                "changed existing {table}"
            );
        }
        assert_eq!(dump(&db, "app_settings"), old[portable::TABLES.len()]);
        assert_eq!(
            db.query_row(
                "SELECT state FROM restore_batches WHERE batch_id=?1",
                params![batch],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "published"
        );
        for asset in super::super::read_assets(&db).unwrap() {
            if asset.state == "missing" {
                assert!(!f.target.root.join(&asset.relative_path).exists());
                continue;
            }
            assert_eq!(
                digest_file(
                    &f.target.root.join(asset.relative_path),
                    &crate::storage::test_support::never_cancelled
                )
                .unwrap(),
                (asset.size_bytes as u64, asset.content_hash)
            );
        }
    }
    triggers_enabled(&f.target);
    let published = all_rows(&f.target.connection.lock().unwrap());
    assert_eq!(
        f.target
            .publish_restore(
                &sealed,
                &ids,
                &crate::storage::test_support::never_cancelled
            )
            .unwrap(),
        Publication::AlreadyPublished
    );
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), published);
    match RestoreIds::prepare_for_batch(
        &f.source,
        f.output.path(),
        &batch,
        &f.target.connection.lock().unwrap(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
    {
        BatchPreparation::AlreadyPublished { batch_id, .. } => assert_eq!(batch_id, batch),
        _ => panic!("replay should not build again"),
    };
}

#[test]
fn restore_publication_cancellation_after_install_or_append_rolls_back_only_owned_additions() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    // Persist the prepared reservation, as a future controller will do before
    // rebuilding. A failed publication must leave it prepared and unchanged.
    {
        let mut db = f.target.connection.lock().unwrap();
        let mut tx = db.transaction().unwrap();
        BatchPlan::new(&ids, &crate::storage::test_support::never_cancelled)
            .unwrap()
            .reserve(&mut tx, &crate::storage::test_support::never_cancelled)
            .unwrap();
        tx.commit().unwrap();
    }
    let before = all_rows(&f.target.connection.lock().unwrap());
    let new_meetings: Vec<_> = read_meetings(sealed.connection())
        .unwrap()
        .into_iter()
        .map(|m| f.target.root.join("meetings").join(m.id))
        .collect();
    let observed = Cell::new(0);
    let error = f
        .target
        .publish_restore(&sealed, &ids, &|| {
            if new_meetings.iter().all(|p| p.join("restored").is_dir()) {
                observed.set(observed.get() + 1);
                observed.get() > 20
            } else {
                false
            }
        })
        .unwrap_err();
    assert!(error.contains("中断"), "{error}");
    assert!(observed.get() > 20);
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), before);
    assert!(new_meetings.iter().all(|p| !p.exists()));
    triggers_enabled(&f.target);
    assert!(matches!(
        f.target
            .publish_restore(
                &sealed,
                &ids,
                &crate::storage::test_support::never_cancelled
            )
            .unwrap(),
        Publication::Published { .. }
    ));
}

#[test]
fn restore_publication_refuses_existing_or_linked_target_and_keeps_unrelated_files() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let meeting = read_meetings(sealed.connection()).unwrap().remove(0).id;
    let collision = f.target.root.join("meetings").join(meeting);
    std::fs::create_dir(&collision).unwrap();
    let unrelated = collision.join("user.txt");
    std::fs::write(&unrelated, b"keep").unwrap();
    let before = all_rows(&f.target.connection.lock().unwrap());
    assert!(f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"keep");
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), before);
    triggers_enabled(&f.target);
    #[cfg(unix)]
    {
        let empty = tempfile::tempdir().unwrap();
        let target = Storage::open(empty.path().into()).unwrap();
        std::os::unix::fs::symlink(f.target.root.join("meetings"), target.root.join("meetings"))
            .unwrap();
        assert!(target
            .publish_restore(
                &sealed,
                &ids,
                &crate::storage::test_support::never_cancelled
            )
            .is_err());
        assert_eq!(std::fs::read(&unrelated).unwrap(), b"keep");
        assert!(target.list_meetings().unwrap().is_empty());
    }
}

#[test]
fn restore_publication_rejects_wrong_workspace_schema_and_late_json_identity_collision() {
    let f = fixture();
    let other = ids(&f, &Uuid::new_v4().to_string());
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    assert!(f
        .target
        .publish_restore(
            &sealed,
            &other,
            &crate::storage::test_support::never_cancelled
        )
        .unwrap_err()
        .contains("ID対応"));
    {
        let db = f.target.connection.lock().unwrap();
        db.execute_batch("CREATE TRIGGER unknown_restore BEFORE INSERT ON meetings BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    }
    assert!(f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled
        )
        .unwrap_err()
        .contains("信頼済み"));
    f.target
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER unknown_restore;")
        .unwrap();
    let manual: String = sealed
        .connection()
        .query_row(
            "SELECT id FROM speakers WHERE label='復元用手動話者' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // A pre-existing draft can introduce a new JSON-only manual identity after
    // preparation. Reuse the incoming manual ID to force an exact collision.
    let meeting = f.target.list_meetings().unwrap().remove(0).id;
    let mut draft = f.target.load_transcript_draft(&meeting).unwrap().unwrap();
    draft.payload.schema_version = crate::current_formats::TRANSCRIPT_DRAFT;
    draft
        .payload
        .manual_speakers
        .push(crate::storage::drafts::ManualSpeaker {
            id: manual.clone(),
            label: "manual".into(),
        });
    f.target
        .save_transcript_draft(&draft.id, draft.lock_version, draft.payload)
        .unwrap();
    let before = all_rows(&f.target.connection.lock().unwrap());
    assert!(f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled
        )
        .unwrap_err()
        .contains("競合"));
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), before);
}

#[test]
fn restore_append_capability_denies_update_delete_ddl_and_restores_triggers_on_error() {
    let mut db = portable::schema().unwrap();
    {
        let guard = AppendOnly::new(&mut db).unwrap();
        let result = guard.with_portable_inserts(|db| {
            for sql in [
                "UPDATE meetings SET title='x'",
                "DELETE FROM meetings",
                "DROP TABLE meetings",
                "CREATE TABLE extra(id)",
                "INSERT INTO app_settings(key,value_json,lock_version,updated_at) VALUES('x','{}',0,0)",
                "ATTACH DATABASE ':memory:' AS other",
            ] {
                assert!(db.execute_batch(sql).is_err(), "allowed {sql}");
            }
            Err::<(), _>("abort".into())
        });
        assert_eq!(result.unwrap_err(), "abort");
    }
    assert!(db
        .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
        .unwrap());
    assert_eq!(
        schema(&db).unwrap(),
        schema(&portable::schema().unwrap()).unwrap()
    );
}

#[test]
fn restore_publication_commit_failure_rolls_back_meetings_and_batch_and_removes_new_files() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let audio = staged(&sealed);
    let before = all_rows(&f.target.connection.lock().unwrap());
    let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = attempts.clone();
    let ready: Vec<(PathBuf, i64)> = sealed
        .connection()
        .prepare("SELECT relative_path,size_bytes FROM file_assets WHERE state='ready'")
        .unwrap()
        .query_map([], |r| {
            Ok((f.target.root.join(r.get::<_, String>(0)?), r.get(1)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    f.target
        .connection
        .lock()
        .unwrap()
        .commit_hook(Some(move || {
            if ready
                .iter()
                .all(|(path, size)| std::fs::metadata(path).is_ok_and(|m| m.len() == *size as u64))
            {
                seen.fetch_add(1, Ordering::SeqCst);
                true
            } else {
                false
            }
        }))
        .unwrap();
    assert!(f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), before);
    for meeting in read_meetings(sealed.connection()).unwrap() {
        assert!(!f.target.root.join("meetings").join(meeting.id).exists());
    }
    // 確定に失敗したと分かるので、移した音声は作業領域へ戻る。
    for (_, source, id) in &audio {
        assert_eq!(identity(source), *id);
    }
    f.target
        .connection
        .lock()
        .unwrap()
        .commit_hook(None::<fn() -> bool>)
        .unwrap();
    triggers_enabled(&f.target);
    assert!(matches!(
        f.target
            .publish_restore(
                &sealed,
                &ids,
                &crate::storage::test_support::never_cancelled
            )
            .unwrap(),
        Publication::Published { .. }
    ));
    // An uncertain outcome must keep maintenance fail-closed, even if SQLite
    // has already returned to autocommit and a rollback error was inconclusive.
    let maintenance = f.target.backup_maintenance().unwrap();
    maintenance.fail_closed();
    drop(maintenance);
    assert!(f.target.maintenance.load(Ordering::Acquire));
    assert!(f
        .target
        .create_meeting("uncertain outcome must block writes")
        .is_err());
}

#[test]
fn restore_append_cancel_after_immutable_children_rolls_back_and_preserves_old_rows() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let mut db = f.target.connection.lock().unwrap();
    let before = all_rows(&db);
    let old: i64 = db
        .query_row("SELECT count(*) FROM utterances", [], |r| r.get(0))
        .unwrap();
    let guard = AppendOnly::new(&mut db).unwrap();
    let tx = rusqlite::Transaction::new_unchecked(
        guard.connection(),
        rusqlite::TransactionBehavior::Immediate,
    )
    .unwrap();
    tx.execute_batch("PRAGMA defer_foreign_keys=ON;").unwrap();
    let error = guard
        .append(sealed.connection(), &|| {
            tx.query_row("SELECT count(*) FROM utterances", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
                > old
        })
        .unwrap_err();
    assert!(error.contains("中断"), "{error}");
    tx.rollback().unwrap();
    drop(guard);
    assert!(db
        .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
        .unwrap());
    assert_eq!(all_rows(&db), before);
}

#[test]
fn restore_publication_rechecks_new_provenance_ids_across_domains_without_retaining_stale_probe_ids(
) {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let origin: String = sealed
        .connection()
        .query_row("SELECT id FROM restore_provenance LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    f.target.connection.lock().unwrap().execute("INSERT INTO meetings(id,title,lifecycle,created_at,updated_at,lock_version) VALUES(?1,'later meeting','draft',0,0,0)",params![origin]).unwrap();
    let before = all_rows(&f.target.connection.lock().unwrap());
    assert!(f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled
        )
        .unwrap_err()
        .contains("復元由来ID"));
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), before);
    f.target
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM meetings WHERE id=?1", params![origin])
        .unwrap();
    assert!(matches!(
        f.target
            .publish_restore(
                &sealed,
                &ids,
                &crate::storage::test_support::never_cancelled
            )
            .unwrap(),
        Publication::Published { .. }
    ));
}

#[test]
fn sealed_workspace_rejects_late_links_and_access_for_other_users() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let check = &crate::storage::test_support::never_cancelled;
    sealed.verify(check).unwrap();
    let root = sealed.root_path().unwrap();
    let relative: String = sealed
        .connection()
        .query_row(
            "SELECT relative_path FROM file_assets WHERE state='ready' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // 音声は作業領域へ複製せず、確認用に展開した場所から置く。
    let asset = sealed.source(&relative).unwrap().path.clone();
    let image = root.join("fixed.sqlite3");
    let outside = tempfile::tempdir().unwrap();
    for target in [&image, &asset] {
        let alias = outside.path().join("external");
        std::fs::hard_link(target, &alias).unwrap();
        assert!(sealed.verify(check).unwrap_err().contains("ハードリンク"));
        std::fs::remove_file(alias).unwrap();
        sealed.verify(check).unwrap();
    }
    for (target, mode) in [(&root, 0o700), (&image, 0o600), (&asset, 0o600)] {
        mon_native::test_support::share_with_others(target);
        assert!(sealed.verify(check).unwrap_err().contains("非公開権限"));
        mon_native::test_support::set_private(target, mode);
        sealed.verify(check).unwrap();
    }
}

#[test]
fn restore_install_detects_late_links_and_cleanup_preserves_outside_and_unknown_files() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let outside = tempfile::tempdir().unwrap();
    let install = Installed::prepare(
        &f.target.root,
        &sealed,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let relative: String = sealed
        .connection()
        .query_row(
            "SELECT relative_path FROM file_assets WHERE state='ready' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let target = f.target.root.join(relative);
    let hardlink = outside.path().join("external");
    std::fs::hard_link(&target, &hardlink).unwrap();
    let extra = target.parent().unwrap().join("user.txt");
    std::fs::write(&extra, b"unknown").unwrap();
    assert!(install
        .verify(&crate::storage::test_support::never_cancelled)
        .unwrap_err()
        .contains("リンク数"));
    let bytes = std::fs::read(&hardlink).unwrap();
    drop(install);
    assert!(!target.exists());
    assert_eq!(std::fs::read(&hardlink).unwrap(), bytes);
    assert_eq!(std::fs::read(&extra).unwrap(), b"unknown");
    // 音声は作業領域へ戻る。足したリンクを外すと、同じ展開先からもう一度置ける。
    std::fs::remove_file(&hardlink).unwrap();
    // Cleanup must also leave a substituted inode at an operation-owned path.
    let clean = tempfile::tempdir().unwrap();
    let target_storage = Storage::open(clean.path().into()).unwrap();
    let install = Installed::prepare(
        &target_storage.root,
        &sealed,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let relative: String = sealed
        .connection()
        .query_row(
            "SELECT relative_path FROM file_assets WHERE state='ready' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let substituted = target_storage.root.join(relative);
    std::fs::rename(&substituted, outside.path().join("owned-moved")).unwrap();
    std::fs::write(&substituted, b"replacement").unwrap();
    assert!(install
        .verify(&crate::storage::test_support::never_cancelled)
        .is_err());
    drop(install);
    assert_eq!(std::fs::read(&substituted).unwrap(), b"replacement");
}

/// 展開した音声ごとの、置き先の相対パスと展開先と実体。
fn staged(sealed: &SealedWorkspace) -> Vec<(String, PathBuf, (u64, u64))> {
    sealed
        .connection()
        .prepare("SELECT relative_path FROM file_assets WHERE state='ready' ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|relative| {
            let relative = relative.unwrap();
            let path = sealed.source(&relative).unwrap().path.clone();
            let id = identity(&path);
            (relative, path, id)
        })
        .collect()
}

fn identity(path: &Path) -> (u64, u64) {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let metadata = crate::native_fs::symlink_metadata(path).unwrap();
    (metadata.dev(), metadata.ino())
}

/// 会議の音声のフォルダーにある、全ての項目と中身。
fn meeting_files(root: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root.join("meetings")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.insert(path.clone(), None);
                folders.push(path);
            } else {
                found.insert(path.clone(), Some(std::fs::read(&path).unwrap()));
            }
        }
    }
    found
}

/// 移動の前・途中（2つ目のファイル）・移動後・読み戻し中・確定の直前。
const POINTS: [&str; 6] = [
    "move-0",
    "recorded-0",
    "move-1",
    "moved",
    "read-back",
    "commit",
];

/// 全てのファイルを1回で記録する確定の、直前と直後。
#[cfg(test)]
const BATCH_POINTS: [&str; 2] = ["listed", "recorded"];

#[test]
fn restore_moves_the_extracted_audio_instead_of_writing_it_again() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let audio = staged(&sealed);
    assert!(audio.len() >= 2);
    f.target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
    // 置いた実体は展開した実体なので、書くのは展開の1回だけ。
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    for (relative, source, id) in audio {
        let target = f.target.root.join(relative);
        assert_eq!(identity(&target), id);
        assert!(!source.exists());
        // 移した後も、本人だけが読み書きできる。
        let metadata = crate::native_fs::symlink_metadata(&target).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
    }
}

#[test]
fn restore_stopped_around_the_move_leaves_nothing_and_can_retry() {
    stopped_restore_leaves_nothing_and_can_retry(&POINTS);
}

#[test]
fn restore_stopped_around_the_ownership_batch_leaves_nothing_and_can_retry() {
    stopped_restore_leaves_nothing_and_can_retry(&BATCH_POINTS);
}

#[cfg(test)]
fn stopped_restore_leaves_nothing_and_can_retry(points: &[&'static str]) {
    for (point, cancel) in points
        .iter()
        .copied()
        .flat_map(|point| [(point, false), (point, true)])
    {
        let f = fixture();
        let ids = ids(&f, &Uuid::new_v4().to_string());
        let sealed = sealed(&f, &ids);
        let audio = staged(&sealed);
        let rows = all_rows(&f.target.connection.lock().unwrap());
        let files = meeting_files(&f.target.root);
        let reached = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = reached.clone();
        let guard = files::fault::set(move |at| {
            if at != point {
                return Ok(());
            }
            seen.set(true);
            if cancel {
                Ok(())
            } else {
                Err("injected".into())
            }
        });
        let error = f
            .target
            .publish_restore(&sealed, &ids, &|| cancel && reached.get())
            .unwrap_err();
        assert!(reached.get(), "{point}");
        let reason = if cancel { "中断" } else { "injected" };
        assert!(error.contains(reason), "{point}: {error}");
        assert_eq!(
            all_rows(&f.target.connection.lock().unwrap()),
            rows,
            "{point}"
        );
        assert_eq!(meeting_files(&f.target.root), files, "{point}");
        for (_, source, id) in &audio {
            assert_eq!(identity(source), *id, "{point}");
        }
        drop(guard);
        assert!(matches!(
            f.target
                .publish_restore(
                    &sealed,
                    &ids,
                    &crate::storage::test_support::never_cancelled
                )
                .unwrap(),
            Publication::Published { .. }
        ));
        for (relative, _, id) in audio {
            assert_eq!(identity(&f.target.root.join(relative)), id, "{point}");
        }
    }
}

#[test]
fn restore_keeps_the_first_reason_when_audio_cannot_be_moved_back() {
    let f = fixture();
    let ids = ids(&f, &Uuid::new_v4().to_string());
    let sealed = sealed(&f, &ids);
    let audio = staged(&sealed);
    let rows = all_rows(&f.target.connection.lock().unwrap());
    let files = meeting_files(&f.target.root);
    let occupied = audio[0].1.clone();
    let planted = occupied.clone();
    let _guard = files::fault::set(move |at| {
        if at != "moved" {
            return Ok(());
        }
        std::fs::write(&planted, b"planted").unwrap();
        Err("injected".into())
    });
    let error = f
        .target
        .publish_restore(
            &sealed,
            &ids,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap_err();
    assert!(error.contains("injected"), "{error}");
    // 戻し先は上書きせず、戻せない音声は回収記録に従って消す。
    assert_eq!(std::fs::read(&occupied).unwrap(), b"planted");
    assert_eq!(all_rows(&f.target.connection.lock().unwrap()), rows);
    assert_eq!(meeting_files(&f.target.root), files);
}

#[test]
fn restore_move_crash_child() {
    let Some(root) = std::env::var_os("MON_RESTORE_CRASH_ROOT") else {
        return;
    };
    let archive = std::env::var_os("MON_RESTORE_CRASH_ARCHIVE").unwrap();
    let point = std::env::var("MON_RESTORE_CRASH_POINT").unwrap();
    let check = crate::storage::test_support::never_cancelled;
    let storage = Storage::open(PathBuf::from(root)).unwrap();
    let selection = storage
        .prepare_additive_restore(Path::new(&archive), &check, &|_| {})
        .unwrap();
    let _guard = files::fault::set(move |at| {
        if at == point {
            println!("MON_RESTORE_CRASHING");
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
            std::process::abort();
        }
        Ok(())
    });
    let confirmation = selection.preview().confirmation_id;
    let _ = selection.publish(&storage, &confirmation, &check, &|_| {});
    panic!("the injected crash did not happen");
}

#[test]
fn restore_crashed_around_the_move_is_removed_at_the_next_start() {
    for point in POINTS {
        crashed_restore_is_removed_at_the_next_start(point);
    }
}

#[test]
fn restore_crashed_around_the_ownership_batch_is_removed_at_the_next_start() {
    for point in BATCH_POINTS {
        crashed_restore_is_removed_at_the_next_start(point);
    }
}

/// 復元を `point` で異常終了させて開き直す。
#[cfg(test)]
fn reopen_after_a_crash(
    point: &str,
) -> (
    Fixture,
    std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>,
) {
    let f = fixture();
    let root = f.target.root.clone();
    let rows = portable_rows(&f.target.connection.lock().unwrap());
    let files = meeting_files(&root);
    let Fixture {
        source,
        target,
        output,
        target_root,
    } = f;
    drop(target);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "storage::backup::publication::tests::restore_move_crash_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("MON_RESTORE_CRASH_ROOT", target_root.path())
        .env(
            "MON_RESTORE_CRASH_ARCHIVE",
            output.path().join("source.monbackup"),
        )
        .env("MON_RESTORE_CRASH_POINT", point)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        !child.status.success() && stdout.contains("MON_RESTORE_CRASHING"),
        "{point}: {stdout} {}",
        String::from_utf8_lossy(&child.stderr)
    );
    let target = Storage::open(target_root.path().into()).unwrap();
    assert_eq!(
        portable_rows(&target.connection.lock().unwrap()),
        rows,
        "{point}"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".mon-stage-"))
        .collect();
    assert!(leftovers.is_empty(), "{point}: {leftovers:?}");
    (
        Fixture {
            source,
            target,
            output,
            target_root,
        },
        files,
    )
}

#[cfg(test)]
fn portable_rows(db: &Connection) -> Vec<Vec<Vec<Value>>> {
    portable::TABLES
        .iter()
        .map(|table| dump(db, table))
        .collect()
}

#[cfg(test)]
fn crashed_restore_is_removed_at_the_next_start(point: &str) {
    let (reopened, files) = reopen_after_a_crash(point);
    assert_eq!(meeting_files(&reopened.target.root), files, "{point}");
}

/// フォルダーの実体は作るまで決まらない。作ってから記録するまでに異常終了したときだけ、
/// 空のフォルダーが1つ、確かめられないものとして残る。
#[test]
fn restore_crashed_before_recording_a_new_folder_keeps_only_that_empty_folder() {
    let (reopened, mut files) = reopen_after_a_crash("created");
    let after = meeting_files(&reopened.target.root);
    let added: Vec<_> = after
        .iter()
        .filter(|(path, _)| !files.contains_key(*path))
        .map(|(path, contents)| (path.clone(), contents.clone()))
        .collect();
    assert!(matches!(added.as_slice(), [(_, None)]), "{added:?}");
    files.extend(added);
    assert_eq!(after, files);
    let state: String = reopened
        .target
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT state FROM maintenance_operations WHERE kind='restore_addition'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "attention");
}
