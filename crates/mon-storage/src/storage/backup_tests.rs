use super::*;
use rusqlite::types::Value;
use std::cell::Cell;

fn asset(storage: &Storage, meeting: &str, bytes: &[u8]) -> FileAsset {
    let relative = PathBuf::from(format!("meetings/{meeting}/audio/source.flac"));
    let path = storage.managed_path(&relative).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    storage
        .register_ready_meeting_asset(meeting, &relative, "audio/flac")
        .unwrap()
}

fn canonical_asset(storage: &Storage, title: &str) -> (Meeting, FileAsset) {
    let id = archive::tests::meeting(storage, title);
    let meeting = storage.get_meeting(&id).unwrap().unwrap();
    let plan = storage.canonical_audio_plan(&id).unwrap();
    let aid = &plan.tracks[0].chunks[0].asset_id;
    let db = storage.connection.lock().unwrap();
    let asset=db.query_row("SELECT id,meeting_id,relative_path,media_type,size_bytes,content_hash,state FROM file_assets WHERE id=?1",[aid],|r|Ok(FileAsset{id:r.get(0)?,meeting_id:r.get(1)?,relative_path:r.get(2)?,media_type:r.get(3)?,size_bytes:r.get(4)?,content_hash:r.get(5)?,state:r.get(6)?})).unwrap();
    (meeting, asset)
}

fn rows(db: &Connection, table: &str) -> Vec<Vec<Value>> {
    let mut statement = db
        .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))
        .unwrap();
    let columns = statement.column_count();
    statement
        .query_map([], |r| (0..columns).map(|i| r.get(i)).collect())
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn wal_snapshot_preserves_all_rows_markdown_transcript_edits() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let (meeting, analysis, _) = super::playback::tests::fixture(&storage);
    storage
        .create_transcript_draft(&meeting, &analysis)
        .unwrap();
    asset(&storage, &meeting, b"second asset");
    let body = super::super::current_minutes_fixture::save(&storage, &meeting, "# 保持する追記\n");
    let mut draft = storage.load_transcript_draft(&meeting).unwrap().unwrap();
    draft
        .payload
        .utterances
        .push(crate::storage::drafts::UtteranceEdit {
            utterance_id: storage
                .load_current_analysis(&meeting)
                .unwrap()
                .unwrap()
                .utterances[0]
                .id
                .clone(),
            effective_text: "保存済みの文字起こし編集".into(),
            speaker_ids: vec![],
        });
    storage
        .save_transcript_draft(&draft.id, draft.lock_version, draft.payload)
        .unwrap();
    let wal = storage.root.join("meetings.sqlite3-wal");
    assert!(wal.metadata().unwrap().len() > 0);
    let snapshot = storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    let stage = snapshot.stage.path().to_path_buf();
    assert_eq!(snapshot.assets.len(), 2);
    assert_eq!(
        read_meetings(&read_only(&snapshot.database).unwrap()).unwrap()[0].id,
        meeting
    );
    let saved = read_only(&snapshot.database).unwrap();
    let original = storage.connection.lock().unwrap();
    let tables: Vec<String> = original.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name").unwrap()
        .query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    for table in tables {
        assert_eq!(rows(&original, &table), rows(&saved, &table), "{table}");
    }
    let markdown: String = saved
        .query_row(
            "SELECT markdown FROM minutes_markdown WHERE meeting_id=?1",
            [&meeting],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(markdown, body.markdown);
    let obsolete_tables: bool = saved.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name IN ('minutes_revisions', 'evidence_links'))",
        [], |r| r.get(0),
    ).unwrap();
    assert!(!obsolete_tables);
    drop(original);
    drop(saved);
    let output = tempfile::tempdir().unwrap();
    snapshot
        .write_archive(
            &mut tempfile::tempfile_in(output.path()).unwrap(),
            output.path(),
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
    drop(snapshot);
    assert!(!stage.exists());
    assert!(storage
        .rename_meeting(
            &meeting,
            "再開後",
            storage.get_meeting(&meeting).unwrap().unwrap().lock_version
        )
        .is_ok());
}

#[test]
fn maintenance_blocks_all_mutations_and_cached_writes_but_keeps_reads_available() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let meeting = storage.create_meeting("元データ").unwrap();
    {
        let db = storage.connection.lock().unwrap();
        db.prepare_cached("UPDATE meetings SET title='cached' WHERE id=?1")
            .unwrap();
    }
    let guard = storage.backup_maintenance().unwrap();
    assert!(storage.backup_maintenance().is_err());
    assert_eq!(storage.list_meetings().unwrap(), vec![meeting.clone()]);
    assert!(storage.create_meeting("拒否").is_err());
    assert!(storage.rename_meeting(&meeting.id, "拒否", 0).is_err());
    {
        let db = storage.connection.lock().unwrap();
        for sql in [
            "DELETE FROM meetings",
            "CREATE TABLE forbidden(id)",
            "PRAGMA foreign_keys=OFF",
            "PRAGMA wal_checkpoint(TRUNCATE)",
            "PRAGMA optimize",
            "ATTACH DATABASE ':memory:' AS forbidden",
        ] {
            assert!(db.execute_batch(sql).is_err(), "{sql}");
        }
        assert!(db
            .prepare_cached("UPDATE meetings SET title='cached' WHERE id=?1")
            .is_err());
    }
    drop(guard);
    assert!(storage.rename_meeting(&meeting.id, "再開", 0).is_ok());
}

fn staged_files(path: &Path) -> usize {
    std::fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                staged_files(&entry.path())
            } else {
                1
            }
        })
        .sum()
}

// 会議ごとに同じ内容の説明は、作業領域にファイルを作らずにバックアップへ書く。
#[test]
fn staged_files_do_not_grow_with_meetings_and_every_manifest_is_in_the_archive() {
    for count in [1, 4] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        for index in 0..count {
            storage.create_meeting(&format!("会議{index}")).unwrap();
        }
        let snapshot = storage
            .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
            .unwrap();
        // DB の写しだけを置く。
        assert_eq!(staged_files(snapshot.stage.path()), 1);
        let output = tempfile::tempdir().unwrap();
        let mut file = tempfile::tempfile_in(output.path()).unwrap();
        let receipt = snapshot
            .write_archive(
                &mut file,
                output.path(),
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
        assert_eq!(receipt.asset_count, count);
        let archive = archive::read(
            &mut file,
            output.path(),
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        assert_eq!(archive.assets.len(), count);
        for path in archive.assets.values() {
            assert_eq!(std::fs::read(path).unwrap(), contents::manifest_bytes());
        }
    }
}

#[test]
fn snapshot_only_stages_registered_files_and_does_not_publish_raw_database() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let meeting = storage.create_meeting("対象").unwrap();
    let managed = asset(&storage, &meeting.id, b"audio");
    for name in ["model.gguf", "temporary.pcm", "engine.log"] {
        std::fs::write(root.path().join(name), b"excluded binary").unwrap();
    }
    let snapshot = storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    assert_eq!(snapshot.assets.len(), 1);
    assert_ne!(snapshot.assets[0].asset.id, managed.id);
    assert!(matches!(snapshot.assets[0].source, AssetSource::Manifest));
    assert_eq!(staged_files(snapshot.stage.path()), 1);
    assert!(!snapshot.database.with_extension("sqlite3-wal").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            snapshot
                .stage
                .path()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            snapshot.database.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn cancellation_during_copy_releases_gate_and_leaves_original_untouched() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let meeting = storage.create_meeting("キャンセル").unwrap();
    let managed = asset(&storage, &meeting.id, &vec![7; 8 * BUFFER_BYTES]);
    let staging = tempfile::tempdir().unwrap();
    let copied = Cell::new(0_u64);
    assert!(storage
        .prepare_backup_snapshot_at(Some(staging.path()), &|| {
            // Cancel at a physical copy boundary, not at a brittle count of
            // validation callbacks. Inspect only this test's private parent.
            for stage in std::fs::read_dir(staging.path()).unwrap() {
                // 作業領域へ写すのは DB だけ。
                let database = stage.unwrap().path().join("snapshot.sqlite3");
                let bytes = database.metadata().map_or(0, |metadata| metadata.len());
                if bytes > 0 {
                    copied.set(bytes);
                    return true;
                }
            }
            false
        })
        .is_err());
    assert!(copied.get() > 0);
    assert_eq!(std::fs::read_dir(staging.path()).unwrap().count(), 0);
    assert!(storage.verify_asset(&managed.id).unwrap());
    assert_eq!(storage.list_meetings().unwrap(), vec![meeting]);
    assert!(storage.create_meeting("再開").is_ok());
}

#[test]
fn panic_releases_maintenance_and_a_later_snapshot_can_succeed() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    storage.create_meeting("保持").unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = storage.backup_maintenance().unwrap();
        panic!("fixture panic outside DB mutex");
    }));
    assert!(result.is_err());
    assert!(storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .is_ok());
}

#[test]
fn active_recording_import_export_track_building_or_ai_job_cannot_start_backup() {
    for kind in ["recording", "track", "import", "export", "building", "job"] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let meeting = storage.create_meeting(kind).unwrap();
        match kind {
            "recording" => {
                storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE meetings SET source_type='recording' WHERE id=?1",
                        params![meeting.id],
                    )
                    .unwrap();
                storage.connection.lock().unwrap().execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES('s',?1,'preparing','system','{}','op',0,0)",params![meeting.id]).unwrap();
            }
            "import" => {
                storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE meetings SET source_type='audio_import' WHERE id=?1",
                        params![meeting.id],
                    )
                    .unwrap();
                storage.connection.lock().unwrap().execute("INSERT INTO audio_imports(id,meeting_id,state,original_file_name,created_at,updated_at) VALUES('i',?1,'copying','source.wav',0,0)",params![meeting.id]).unwrap();
            }
            "track" => {
                let db = storage.connection.lock().unwrap();
                db.execute(
                    "UPDATE meetings SET source_type='recording' WHERE id=?1",
                    params![meeting.id],
                )
                .unwrap();
                db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES('s',?1,'saved','system','{}','op',0,0)",params![meeting.id]).unwrap();
                db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('t',?1,'s','mic','caf',48000,1,'writing',0,0)",params![meeting.id]).unwrap();
            }
            "export" => {
                storage.connection.lock().unwrap().execute("INSERT INTO export_records(id,meeting_id,request_hash,exported_content_hash,output_content_hash,output_size_bytes,format,destination_path,state,created_at,updated_at) VALUES('e',?1,?2,?2,?2,0,'markdown','/tmp/output.md','writing',0,0)",params![meeting.id,"a".repeat(64)]).unwrap();
            }
            "building" => {
                storage.connection.lock().unwrap().execute("INSERT INTO analysis_revisions(id,meeting_id,revision_no,origin,publication_state,audio_manifest_hash,profile_snapshot_json,config_json,content_hash,schema_version,created_at) VALUES('a',?1,1,'engine','building',?2,'{}','{}',?2,1,0)",params![meeting.id,"a".repeat(64)]).unwrap();
            }
            "job" => {
                storage
                    .enqueue_job(JobSpec {
                        meeting_id: meeting.id,
                        kind: JobKind::Transcription,
                        operation_id: "op".into(),
                        input_analysis_id: None,
                        input_hash: "a".repeat(64),
                        profile_snapshot: serde_json::json!({}),
                        parameters: serde_json::json!({"schemaVersion":4}),
                        total_units: Some(1),
                    })
                    .unwrap();
                storage.acquire_next_job().unwrap().unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            storage
                .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
                .err()
                .unwrap()
                .contains("停止"),
            "{kind}"
        );
        assert!(!storage.maintenance.load(Ordering::Acquire));
    }
}

#[test]
fn changed_missing_unsafe_and_nonready_assets_are_rejected_without_mutating_source() {
    for kind in ["changed", "missing", "escape", "wrong_meeting", "state"] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let (meeting, managed) = canonical_asset(&storage, kind);
        let path = storage
            .managed_path(Path::new(&managed.relative_path))
            .unwrap();
        match kind {
            "changed" => std::fs::write(path, b"other").unwrap(),
            "missing" => std::fs::remove_file(path).unwrap(),
            "escape" | "wrong_meeting" => {
                let relative = if kind == "escape" {
                    "../outside"
                } else {
                    "meetings/other/audio.flac"
                };
                storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE file_assets SET relative_path=?1 WHERE id=?2",
                        params![relative, managed.id],
                    )
                    .unwrap();
            }
            "state" => {
                storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE file_assets SET state='missing' WHERE id=?1",
                        params![managed.id],
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            storage
                .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
                .is_err(),
            "{kind}"
        );
        assert_eq!(storage.list_meetings().unwrap(), vec![meeting]);
        assert!(storage.create_meeting("再開").is_ok());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn symlinked_parent_and_file_are_rejected_even_if_bytes_and_hash_match() {
    for parent in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let (_, managed) = canonical_asset(&storage, "alias");
        let path = storage
            .managed_path(Path::new(&managed.relative_path))
            .unwrap();
        let external = outside.path().join(path.file_name().unwrap());
        std::fs::copy(&path, &external).unwrap();
        std::fs::remove_file(&path).unwrap();
        if parent {
            std::fs::rename(path.parent().unwrap(), root.path().join("original-audio")).unwrap();
            mon_native::symlink_or_return!(outside.path(), path.parent().unwrap());
        } else {
            mon_native::symlink_or_return!(&external, &path);
        }
        assert!(storage
            .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
            .is_err());
        assert!(storage.create_meeting("再開").is_ok());
    }
}

#[test]
fn schema_and_staged_bytes_corruption_are_detected() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    canonical_asset(&storage, "破損検知");
    let snapshot = storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    // 写しを作った後に、同じ大きさのまま変わった音声も、書き出し時の照合で見つける。
    let AssetSource::File(audio) = &snapshot.assets.last().unwrap().source else {
        panic!("会議音声がありません");
    };
    let mut bytes = std::fs::read(audio).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(audio, bytes).unwrap();
    let output = tempfile::tempdir().unwrap();
    assert!(snapshot
        .write_archive(
            &mut tempfile::tempfile_in(output.path()).unwrap(),
            output.path(),
            &crate::storage::test_support::never_cancelled,
        )
        .is_err());
    drop(snapshot);
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE schema_migrations SET checksum=?1",
            params!["0".repeat(64)],
        )
        .unwrap();
    assert!(storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .err()
        .unwrap()
        .contains("非対応の会議DB形式"));
    assert!(storage.create_meeting("再開").is_ok());
}

fn queued(storage: &Storage, meeting: &str) -> JobSnapshot {
    storage
        .enqueue_job(JobSpec {
            meeting_id: meeting.into(),
            kind: JobKind::Transcription,
            operation_id: Uuid::new_v4().to_string(),
            input_analysis_id: None,
            input_hash: "a".repeat(64),
            profile_snapshot: serde_json::json!({"modelName":"fixture","modelHash":"b".repeat(64)}),
            parameters: serde_json::json!({"schemaVersion":4}),
            total_units: Some(4),
        })
        .unwrap()
}

#[test]
fn queued_job_cannot_start_while_snapshot_exists_and_fixed_conditions_are_preserved() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let meeting = storage.create_meeting("待機ジョブ").unwrap();
    let job = queued(&storage, &meeting.id);
    let original = storage.fixed_job_input(&job.id).unwrap();
    let snapshot = storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    let db = read_only(&snapshot.database).unwrap();
    assert_eq!(
        super::super::jobs::read_fixed_input(&db, &job.id).unwrap(),
        original
    );
    assert!(storage.acquire_next_job().is_err());
    assert_eq!(storage.get_job(&job.id).unwrap().state, "queued");
    drop(db);
    drop(snapshot);
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, job.id);
}

#[test]
fn historical_checkpoints_are_not_backup_dependencies() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let meeting = storage.create_meeting("過去のチェックポイント").unwrap();
    let job = queued(&storage, &meeting.id);
    storage.acquire_next_job().unwrap().unwrap();
    storage
        .save_job_checkpoint(&job.id, 0, 1, serde_json::json!({"unit":1}))
        .unwrap();
    storage.request_job_pause(&job.id, "user").unwrap();
    storage
        .save_job_checkpoint(&job.id, 1, 2, serde_json::json!({"unit":2}))
        .unwrap();
    assert_eq!(storage.get_job(&job.id).unwrap().state, "paused");
    assert!(storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .is_ok());
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE job_checkpoints SET checkpoint_json='{}' WHERE job_id=?1 AND sequence=1",
            params![job.id],
        )
        .unwrap();
    // Backup excludes job history and does not validate or repair old checkpoints.
    assert!(storage.fixed_job_input(&job.id).is_ok());
    assert!(storage
        .prepare_backup_snapshot(&crate::storage::test_support::never_cancelled)
        .is_ok());
    assert!(storage.create_meeting("再開").is_ok());
}

#[test]
fn capacity_overflow_and_grown_file_are_bounded_rejections() {
    let root = tempfile::tempdir().unwrap();
    assert!(check_capacity(root.path(), u64::MAX)
        .unwrap_err()
        .contains("範囲外"));
    let path = root.path().join("growing");
    std::fs::write(&path, vec![0; 2 * BUFFER_BYTES]).unwrap();
    let mut file = File::open(path).unwrap();
    assert!(stream(
        &mut file,
        None,
        BUFFER_BYTES as u64,
        &crate::storage::test_support::never_cancelled
    )
    .unwrap_err()
    .contains("サイズ"));
}
