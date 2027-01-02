use super::*;
use serde_json::json;

#[test]
fn retired_transcript_cleanup_kind_is_not_a_current_job() {
    assert!(serde_json::from_str::<JobKind>("\"transcript_cleanup\"").is_err());
    for (wire, kind) in [
        ("transcription", JobKind::Transcription),
        ("diarization", JobKind::Diarization),
        ("minutes_generation", JobKind::MinutesGeneration),
    ] {
        assert_eq!(
            serde_json::from_value::<JobKind>(json!(wire)).unwrap(),
            kind
        );
    }
}

pub(super) fn audio_job(meeting_id: &str, operation_id: &str) -> JobSpec {
    JobSpec {
        meeting_id: meeting_id.into(),
        kind: JobKind::Transcription,
        operation_id: operation_id.into(),
        input_analysis_id: None,
        input_hash: "a".repeat(64),
        profile_snapshot: json!({"engine": "test", "model_hash": "b".repeat(64)}),
        parameters: json!({"schemaVersion":4,"window_seconds": 30}),
        total_units: Some(10),
    }
}

#[test]
fn notification_jobs_cross_meetings_and_keep_watched_terminal_work_beyond_history() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("通知対象").unwrap();
    let other = storage.create_meeting("別会議").unwrap();
    let active = storage
        .enqueue_job(audio_job(&meeting.id, "active"))
        .unwrap();
    let watched = storage
        .enqueue_job(audio_job(&meeting.id, "old-watched"))
        .unwrap();
    storage
        .finish_job(&watched.id, 0, "cancelled", None)
        .unwrap();
    for index in 0..110 {
        let job = storage
            .enqueue_job(audio_job(&meeting.id, &format!("history-{index}")))
            .unwrap();
        storage.finish_job(&job.id, 0, "cancelled", None).unwrap();
    }
    let newest = storage.list_jobs(&meeting.id).unwrap()[0].clone();
    let unrelated = storage
        .enqueue_job(audio_job(&other.id, "other-active"))
        .unwrap();
    assert_eq!(storage.list_jobs(&meeting.id).unwrap().len(), 100);
    let before = storage.get_job(&active.id).unwrap();
    let rows = storage
        .notification_jobs(&[watched.id.clone(), watched.id.clone()])
        .unwrap();
    assert_eq!(rows.len(), 4);
    for id in [&active.id, &watched.id, &newest.id, &unrelated.id] {
        assert_eq!(rows.iter().filter(|row| &row.job.id == id).count(), 1);
    }
    assert!(rows.iter().all(|row| row.meeting_title
        == if row.job.meeting_id == meeting.id {
            "通知対象"
        } else {
            "別会議"
        }));
    assert_eq!(
        storage.get_job(&active.id).unwrap(),
        before,
        "notification reads must not advance work"
    );
    storage
        .finish_job(&active.id, 0, "cancelled", None)
        .unwrap();
    assert!(storage
        .notification_jobs(std::slice::from_ref(&active.id))
        .unwrap()
        .iter()
        .any(|row| row.job.id == active.id && row.job.state == "cancelled"));
    assert!(!storage
        .notification_jobs(&[])
        .unwrap()
        .iter()
        .any(|row| row.job.id == active.id));
}

#[test]
fn notification_jobs_reject_obsolete_formats() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("現行形式").unwrap();
    for version in [0, 1, 2, 3, 5, 99] {
        let mut spec = audio_job(&meeting.id, &format!("unsupported-{version}"));
        spec.parameters["schemaVersion"] = json!(version);
        assert!(storage.enqueue_job(spec).unwrap_err().contains("非対応"));
    }
    let job = storage
        .enqueue_job(audio_job(&meeting.id, "current"))
        .unwrap();
    assert_eq!(storage.notification_jobs(&[]).unwrap()[0].job.id, job.id);
    // DB の制限を通らずに保存された古い形式の処理も、全文から判定した場合と同じエラーで拒む。
    let parameters = json!({"schemaVersion":5,"mode":"unknown","window_seconds":30});
    {
        let db = storage.connection.lock().unwrap();
        db.execute_batch("DROP TRIGGER current_job_format").unwrap();
        db.execute(
            "INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,total_units,completed_units,created_at,updated_at)
             SELECT 'obsolete',meeting_id,kind,state,'obsolete',input_hash,profile_snapshot_json,?1,spec_hash,total_units,completed_units,created_at,updated_at FROM processing_jobs WHERE id=?2",
            params![parameters.to_string(), job.id],
        )
        .unwrap();
    }
    assert_eq!(
        storage.notification_jobs(&[]).unwrap_err(),
        crate::current_formats::job("transcription", &parameters).unwrap_err()
    );
}

#[test]
fn notification_jobs_keep_latest_per_kind_without_invalid_or_missing_watch_targets() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("三工程").unwrap();
    let transcription = storage
        .enqueue_job(audio_job(&meeting.id, "transcription"))
        .unwrap();
    storage.connection.lock().unwrap().execute(
        "INSERT INTO analysis_revisions (id, meeting_id, revision_no, origin, publication_state, audio_manifest_hash, profile_snapshot_json, config_json, content_hash, schema_version, created_at) VALUES ('notification-input', ?1, 1, 'engine', 'candidate', ?2, '{}', '{}', ?3, 1, 0)",
        params![meeting.id, "a".repeat(64), "0".repeat(64)],
    ).unwrap();
    let committed = storage
        .commit_analysis_candidate(&meeting.id, "notification-input", 0, false)
        .unwrap();
    for kind in [JobKind::Diarization, JobKind::MinutesGeneration] {
        let mut spec = audio_job(&meeting.id, kind.as_str());
        spec.kind = kind;
        if spec.kind == JobKind::MinutesGeneration {
            spec.parameters = json!({"generation":{"schemaVersion":9}});
        } else {
            spec.parameters["schemaVersion"] = json!(3);
        }
        spec.input_analysis_id = Some("notification-input".into());
        spec.input_hash = committed.content_hash.clone();
        let job = storage.enqueue_job(spec).unwrap();
        storage.finish_job(&job.id, 0, "cancelled", None).unwrap();
    }
    storage
        .finish_job(&transcription.id, 0, "cancelled", None)
        .unwrap();
    let rows = storage
        .notification_jobs(&[uuid::Uuid::new_v4().to_string()])
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(storage.notification_jobs(&["not-a-job-id".into()]).is_err());
    assert_eq!(
        rows.iter()
            .map(|row| &row.job.kind)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
}

#[test]
fn notification_output_checks_exact_hash_and_ownership_beyond_visible_candidate_history() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = super::super::analysis::tests::saved_meeting(&storage);
    let mut spec = audio_job(&meeting.id, "notification-output");
    spec.total_units = Some(1);
    let mut input = super::super::analysis::tests::input();
    input.profile_snapshot = spec.profile_snapshot.clone();
    let (source, known) = storage.recorded_analysis_input(&meeting.id).unwrap();
    let known = known.unwrap();
    spec.parameters["source"] = serde_json::to_value(&source).unwrap();
    spec.parameters["knownInput"] = serde_json::to_value(&known).unwrap();
    input.config["audioCoverage"] = json!({"mode":"known_runs","runCount":known.runs.len(),"missingRangeCount":known.gaps.iter().filter(|g|!g.recovered).count(),"timeBase":"meeting"});

    let job = storage.enqueue_job(spec).unwrap();
    assert!(storage.notification_output(&job.id).is_err());
    storage.acquire_next_job().unwrap().unwrap();
    storage
        .save_job_checkpoint(&job.id, 0, 1, json!({"outputs":[]}))
        .unwrap();
    let id = storage
        .finish_transcription_candidate(&meeting.id, &job.id, 1, input.clone())
        .unwrap();
    for _ in 0..25 {
        storage
            .create_analysis_candidate(&meeting.id, input.clone())
            .unwrap();
    }
    let proof = storage.notification_output(&job.id).unwrap();
    assert_eq!(proof.job.id, job.id);
    assert_eq!(proof.job.output_analysis_id.as_deref(), Some(id.as_str()));
    assert_eq!(proof.publication_state, "candidate");
    assert!(valid_hash(&proof.content_hash));
    let before = storage.get_meeting(&meeting.id).unwrap();
    assert_eq!(
        storage.notification_output(&job.id).unwrap().content_hash,
        proof.content_hash
    );
    assert_eq!(
        storage.get_meeting(&meeting.id).unwrap(),
        before,
        "proof is read-only"
    );
    assert!(storage.notification_output("not-a-job-id").is_err());
    assert!(storage
        .notification_output(&uuid::Uuid::new_v4().to_string())
        .is_err());
    // Candidate corruption must withhold success without relaxing the
    // separate immutable-content guard on committed revisions.
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE utterances SET effective_text='改変' WHERE analysis_revision_id=?1",
            params![id],
        )
        .unwrap();
    }
    assert!(storage.notification_output(&job.id).is_err());
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE utterances SET effective_text=recognized_text WHERE analysis_revision_id=?1",
            params![id],
        )
        .unwrap();
    assert_eq!(
        storage.notification_output(&job.id).unwrap().content_hash,
        proof.content_hash
    );
    let adopted = storage
        .commit_analysis_candidate(&meeting.id, &id, 0, false)
        .unwrap();
    assert_eq!(
        storage
            .notification_output(&job.id)
            .unwrap()
            .publication_state,
        "committed"
    );
    assert_eq!(proof.content_hash, adopted.content_hash);
    assert!(storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE utterances SET effective_text='改変' WHERE analysis_revision_id=?1",
            params![id],
        )
        .is_err());
    assert_eq!(
        storage.notification_output(&job.id).unwrap().content_hash,
        proof.content_hash
    );
}

#[test]
fn job_pauses_at_checkpoint_and_recording_blocks_resume() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("処理").unwrap();
    let spec = audio_job(&meeting.id, "operation-1");
    let queued = storage.enqueue_job(spec.clone()).unwrap();
    assert_eq!(queued.state, "queued");
    assert_eq!(storage.enqueue_job(spec.clone()).unwrap(), queued);
    let mut changed = spec;
    changed.parameters = json!({"window_seconds": 60});
    assert!(storage.enqueue_job(changed).is_err());
    let running = storage.acquire_next_job().unwrap().unwrap();
    assert_eq!(running.id, queued.id);
    assert_eq!(running.state, "running");
    assert!(storage.acquire_next_job().unwrap().is_none());
    assert!(storage.request_pause_for_recording().unwrap());
    assert!(storage.acquire_next_job().unwrap().is_none());
    assert!(storage
        .save_job_checkpoint(&running.id, 1, 2, json!({"part": 2}))
        .is_err());
    let paused = storage
        .save_job_checkpoint(&running.id, 0, 2, json!({"part": 2}))
        .unwrap();
    assert_eq!(paused.state, "paused");
    assert_eq!(paused.completed_units, 2);
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE meetings SET source_type = 'recording' WHERE id = ?1",
            params![meeting.id],
        )
        .unwrap();
    storage.connection.lock().unwrap().execute(
        "INSERT INTO recording_sessions (id, meeting_id, state, capture_mode, capture_config_json, start_operation_id, created_at, updated_at) VALUES ('recording', ?1, 'recording', 'system', '{}', 'start', 0, 0)",
        params![meeting.id],
    ).unwrap();
    assert_eq!(storage.resume_job(&running.id).unwrap().state, "queued");
    assert!(storage.acquire_next_job().unwrap().is_none());
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE recording_sessions SET state = 'saved' WHERE id = 'recording'",
            [],
        )
        .unwrap();
    assert_eq!(
        storage.acquire_next_job().unwrap().unwrap().completed_units,
        2
    );
    assert!(storage
        .save_job_checkpoint(&running.id, 2, 11, json!({}))
        .is_err());
    assert_eq!(
        storage
            .save_job_checkpoint(&running.id, 2, 10, json!({"part": 10}))
            .unwrap()
            .state,
        "running"
    );
    assert!(storage
        .finish_job(&running.id, 2, "succeeded", None)
        .is_err());
    assert!(storage
        .finish_job(&running.id, 10, "succeeded", None)
        .is_err());
    assert_eq!(storage.get_job(&running.id).unwrap().state, "running");
    assert!(storage.resume_job(&running.id).is_err());
}

#[test]
fn checkpoint_insert_and_job_update_roll_back_together() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("処理").unwrap();
    let job = storage
        .enqueue_job(audio_job(&meeting.id, "checkpoint-rollback"))
        .unwrap();
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, job.id);
    storage
        .save_job_checkpoint(&job.id, 0, 2, json!({"part": 2}))
        .unwrap();
    let before = storage.request_job_pause(&job.id, "user").unwrap();
    assert_eq!(before.state, "pausing");
    {
        let db = storage.connection.lock().unwrap();
        db.execute_batch(
            "CREATE TEMP TRIGGER reject_checkpoint_job_update
             BEFORE UPDATE OF completed_units ON main.processing_jobs
             WHEN EXISTS (SELECT 1 FROM main.job_checkpoints
                          WHERE job_id=NEW.id AND completed_units=NEW.completed_units)
             BEGIN SELECT RAISE(ABORT, 'チェックポイント後のジョブ更新に失敗'); END;",
        )
        .unwrap();
    }
    let error = storage
        .save_job_checkpoint(&job.id, 2, 3, json!({"part": 3}))
        .unwrap_err();
    assert!(error.contains("チェックポイント後のジョブ更新に失敗"));
    assert_eq!(storage.get_job(&job.id).unwrap(), before);
    {
        let db = storage.connection.lock().unwrap();
        let (sequence, units, count): (i64, i64, i64) = db
            .query_row(
                "SELECT max(sequence), max(completed_units), count(*)
                 FROM job_checkpoints WHERE job_id=?1",
                [&job.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((sequence, units, count), (1, 2, 1));
        db.execute_batch("DROP TRIGGER temp.reject_checkpoint_job_update")
            .unwrap();
    }
    let retry = storage
        .save_job_checkpoint(&job.id, 2, 3, json!({"part": 3}))
        .unwrap();
    assert_eq!((retry.state.as_str(), retry.completed_units), ("paused", 3));
    assert_eq!(
        storage.fixed_job_input(&job.id).unwrap().1,
        Some(json!({"part": 3}))
    );
}

#[test]
fn running_job_is_interrupted_on_reopen_and_corrupt_checkpoint_blocks_resume() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("処理").unwrap();
    let job = storage
        .enqueue_job(audio_job(&meeting.id, "operation-2"))
        .unwrap();
    storage.acquire_next_job().unwrap().unwrap();
    storage
        .save_job_checkpoint(&job.id, 0, 3, json!({"part": 3}))
        .unwrap();
    drop(storage);
    let reopened = Storage::open(temp.path().to_owned()).unwrap();
    assert_eq!(
        load_job(&reopened.connection.lock().unwrap(), &job.id)
            .unwrap()
            .unwrap()
            .state,
        "interrupted"
    );
    assert_eq!(reopened.resume_job(&job.id).unwrap().state, "queued");
    assert_eq!(
        reopened
            .acquire_next_job()
            .unwrap()
            .unwrap()
            .completed_units,
        3
    );
    drop(reopened);
    let reopened = Storage::open(temp.path().to_owned()).unwrap();
    reopened
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE job_checkpoints SET checkpoint_json = '{\"part\":4}' WHERE job_id = ?1",
            params![job.id],
        )
        .unwrap();
    assert!(reopened.resume_job(&job.id).is_err());
}

#[test]
fn minutes_job_requires_matching_committed_analysis() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().to_owned()).unwrap();
    let meeting = storage.create_meeting("処理").unwrap();
    let other = storage.create_meeting("別会議").unwrap();
    storage.connection.lock().unwrap().execute(
        "INSERT INTO analysis_revisions (id, meeting_id, revision_no, origin, publication_state, audio_manifest_hash, profile_snapshot_json, config_json, content_hash, schema_version, created_at) VALUES ('analysis', ?1, 1, 'engine', 'candidate', ?2, '{}', '{}', ?3, 1, 0)",
        params![meeting.id, "a".repeat(64), "0".repeat(64)],
    ).unwrap();
    let committed = storage
        .commit_analysis_candidate(&meeting.id, "analysis", 0, false)
        .unwrap();
    let mut spec = audio_job(&other.id, "minutes-1");
    spec.kind = JobKind::MinutesGeneration;
    spec.parameters = json!({"generation":{"schemaVersion":9}});
    spec.input_analysis_id = Some("analysis".into());
    spec.input_hash = committed.content_hash.clone();
    assert!(storage.enqueue_job(spec.clone()).is_err());
    spec.meeting_id = meeting.id;
    spec.input_hash = "f".repeat(64);
    assert!(storage.enqueue_job(spec.clone()).is_err());
    spec.input_hash = committed.content_hash;
    assert_eq!(storage.enqueue_job(spec).unwrap().state, "queued");
    let cancelled = storage
        .enqueue_job(audio_job(&other.id, "cancel-1"))
        .unwrap();
    assert_eq!(
        storage
            .finish_job(&cancelled.id, 0, "cancelled", None)
            .unwrap()
            .state,
        "cancelled"
    );
    assert!(storage
        .finish_job(&cancelled.id, 0, "failed", Some("retry"))
        .is_err());
}

// 通知の読み出しの問い合わせは、会議の数に比例しない。
#[test]
fn notification_jobs_query_count_does_not_grow_with_meetings() {
    let prepared = |meetings: usize| {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        for index in 0..meetings {
            let meeting = storage.create_meeting(&format!("会議{index}")).unwrap();
            let mut spec = audio_job(&meeting.id, &format!("transcription-{index}"));
            storage.enqueue_job(spec.clone()).unwrap();
            // 後続処理かどうかを調べる種類の処理も含める。
            let input = format!("input-{index}");
            storage.connection.lock().unwrap().execute(
                "INSERT INTO analysis_revisions (id, meeting_id, revision_no, origin, publication_state, audio_manifest_hash, profile_snapshot_json, config_json, content_hash, schema_version, created_at) VALUES (?1, ?2, 1, 'engine', 'candidate', ?3, '{}', '{}', ?4, 1, 0)",
                params![input, meeting.id, "a".repeat(64), "0".repeat(64)],
            ).unwrap();
            let committed = storage
                .commit_analysis_candidate(&meeting.id, &input, 0, false)
                .unwrap();
            spec.kind = JobKind::VoiceMatching;
            spec.input_analysis_id = Some(input);
            spec.input_hash = committed.content_hash;
            spec.operation_id = format!("matching-{index}");
            spec.parameters = json!({"voice":{"schemaVersion":crate::current_formats::VOICE}});
            storage.enqueue_job(spec).unwrap();
        }
        let (rows, statements) =
            crate::storage::test_support::prepared_statements(&storage, || {
                storage.notification_jobs(&[]).unwrap()
            });
        assert_eq!(rows.len(), meetings * 2);
        statements
    };
    // 60件は120行で、画面の履歴の上限（100行）を超える。
    assert_eq!(prepared(60), prepared(10));
}

// 解析工程との対応は、工程のジョブ、その再実行、自動の後続処理の印だけで決まる。
#[test]
fn analysis_operations_follow_only_retries_and_automatic_stage_tags() {
    // 問い合わせが読む列だけを持つ表で、対応の条件を確かめる。
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(r#"
        CREATE TABLE processing_jobs(id TEXT PRIMARY KEY, meeting_id TEXT, kind TEXT, state TEXT,
            retry_of_job_id TEXT, parameters_json TEXT, input_analysis_id TEXT, output_analysis_id TEXT);
        CREATE TABLE analysis_flows(id TEXT, meeting_id TEXT UNIQUE, transcription_job_id TEXT,
            diarization_job_id TEXT, created_at INTEGER);
        CREATE TABLE analysis_revisions(id TEXT PRIMARY KEY, meeting_id TEXT, config_json TEXT);
        INSERT INTO analysis_flows VALUES('flow','m','transcription','diarization',7);
        INSERT INTO analysis_revisions VALUES('separated','m','{"jobId":"diarization"}'),
            ('completed','m','{"speakerCompletion":{"jobId":"completion"}}'),
            ('unfinished','m','{"speakerCompletion":{"jobId":"failed-completion"}}');
        INSERT INTO processing_jobs VALUES
            ('transcription','m','transcription','succeeded',NULL,'{}',NULL,'text'),
            ('retry','m','transcription','failed','transcription','{}',NULL,NULL),
            ('retry-again','m','transcription','queued','retry','{}',NULL,NULL),
            ('diarization','m','diarization','succeeded',NULL,'{}','text','published'),
            ('completion','m','speaker_completion','succeeded',NULL,'{"automaticAnalysisProgress":true}','published',NULL),
            ('failed-completion','m','speaker_completion','failed',NULL,'{"automaticAnalysisProgress":true}','published',NULL),
            ('after-revision','m','voice_matching','queued',NULL,'{"automaticAnalysisProgress":true}','separated',NULL),
            ('after-completion','m','voice_matching','queued',NULL,'{"automaticAnalysisProgress":true}','completed',NULL),
            ('after-failure','m','voice_matching','queued',NULL,'{"automaticAnalysisProgress":true}','unfinished',NULL),
            ('manual','m','voice_matching','queued',NULL,'{"automaticAnalysisProgress":false}','published',NULL),
            ('other-meeting','n','transcription','queued',NULL,'{}',NULL,NULL);
    "#).unwrap();
    let mut ids: Vec<String> = db
        .prepare("SELECT id FROM processing_jobs ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let found = analysis_operations(&db, &serde_json::to_string(&ids).unwrap()).unwrap();
    assert!(found
        .values()
        .all(|operation| operation.id == "flow" && operation.started_at_ms == 7));
    ids.retain(|id| found.contains_key(id));
    assert_eq!(
        ids,
        [
            "after-completion",
            "after-revision",
            "completion",
            "diarization",
            "failed-completion",
            "retry",
            "retry-again",
            "transcription",
        ]
    );
}
