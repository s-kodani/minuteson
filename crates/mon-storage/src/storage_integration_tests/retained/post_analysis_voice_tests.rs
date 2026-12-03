use super::*;

const NEVER: fn() -> bool = crate::storage::test_support::never_cancelled;

fn fixture(cleanup_pending: bool) -> (tempfile::TempDir, Storage, String, String, Intent) {
    let (root, storage, meeting, spec, mut plan) =
        crate::storage::speaker_completion::tests::fixture();
    let proof = |name: &str| {
        let path = root.path().join(name);
        std::fs::write(&path, name).unwrap();
        mon_native::file_verification::Fingerprint::capture_retained(&path, &NEVER).unwrap()
    };
    plan.engine.executable = proof("sherpa-cli");
    plan.engine.segmentation_model = proof("seg.onnx");
    plan.engine.embedding_model = proof("emb.onnx");
    plan.engine.runtime_libraries = vec![proof("runtime-library")];
    plan.extractor.library = plan.engine.runtime_libraries[0].clone();
    plan.extractor.helper = proof("extractor");

    let (source, _, _) = crate::storage::imports::tests::pending_wav(&storage, "voice-source");
    if cleanup_pending {
        storage.connection.lock().unwrap().execute_batch(
            "CREATE TRIGGER pause_source_cleanup BEFORE UPDATE OF phase ON meeting_audio_commits
             WHEN NEW.phase='cleaned' BEGIN SELECT RAISE(ABORT,'synthetic cleanup pause'); END;",
        ).unwrap();
        assert!(storage
            .finalize_audio_import(&source.id)
            .unwrap_err()
            .contains("synthetic cleanup pause"));
        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER pause_source_cleanup")
            .unwrap();
    } else {
        storage.finalize_audio_import(&source.id).unwrap();
    }
    let intent = {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        let person = Uuid::new_v4().to_string();
        let sample = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO voice_people VALUES(?1,'田中',1,0)", [&person])
            .unwrap();
        tx.execute(
            "INSERT INTO voice_samples(id,person_id,model_hash,extractor_version,dimension,vector,source_meeting_id,start_us,end_us,created_at)
             VALUES(?1,?2,?3,?4,2,?5,?6,0,3000000,0)",
            params![sample, person, plan.engine.embedding_model.sha256, mon_core::media::voice_identity::EXTRACTOR,
                mon_core::media::voice_identity::encode(&[1., 0.]).unwrap(), source.meeting_id],
        ).unwrap();
        tx.execute(
            "INSERT INTO voice_sample_audio(id,state) VALUES(?1,'unavailable')",
            [&sample],
        )
        .unwrap();
        record_fixed(
            &tx,
            &meeting,
            spec.input_analysis_id.as_deref().unwrap(),
            true,
            Ok(Execution {
                engine: plan.engine,
                extractor: plan.extractor,
                managed: None,
                runtime: plan.resident_runtime,
            }),
        )
        .unwrap();
        let id: String = tx
            .query_row(
                "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
                [&meeting],
                |r| r.get(0),
            )
            .unwrap();
        let intent = read(&tx, &id).unwrap();
        tx.commit().unwrap();
        intent
    };
    (root, storage, meeting, source.meeting_id, intent)
}

fn acquire_matching(
    storage: &Storage,
    meeting: &str,
    intent: &Intent,
) -> (JobSnapshot, JobSpec, crate::storage::voice::Plan) {
    storage.drain_post_analysis(&NEVER).unwrap();
    let completion = {
        let db = storage.connection.lock().unwrap();
        let state = read(&db, &intent.id).unwrap();
        assert_eq!(
            state.phase, "completion_enqueued",
            "後続処理を開始できませんでした"
        );
        state
    };
    let job = storage.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(Some(&job.id), completion.completion_job_id.as_ref());
    let (spec, _) = storage.fixed_job_input(&job.id).unwrap();
    let plan: crate::speaker_completion::Plan =
        serde_json::from_value(spec.parameters["completion"].clone()).unwrap();
    let speaker = plan.references[0].speaker_id.clone();
    let result = crate::speaker_completion::Decision {
        needs_review: false,
        lineage: plan.targets[0].lineage.clone(),
        speaker_id: Some(speaker.clone()),
        body_best: Some(speaker),
        similarity: Some(0.95),
        runner_up: Some(0.1),
        reason: "applied".into(),
    };
    storage
        .publish_completion_result(&spec, &plan, &[result], &job.id)
        .unwrap();
    let before_matching = storage.voice_context(meeting).unwrap();
    assert_ne!(before_matching.analysis_id, intent.current_analysis_id);
    assert_ne!(before_matching.working_hash, intent.working_hash);
    {
        let db = storage.connection.lock().unwrap();
        let state = read(&db, &intent.id).unwrap();
        assert_eq!(state.phase, "matching_pending");
        assert_eq!(state.current_analysis_id, before_matching.analysis_id);
        assert_eq!(state.working_hash, before_matching.working_hash);
    }

    storage.drain_post_analysis(&NEVER).unwrap();
    let job = storage.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, JobKind::VoiceMatching);
    assert_eq!(job.operation_id, intent.matching_operation_id);
    let (spec, _) = storage.fixed_job_input(&job.id).unwrap();
    let plan: crate::storage::voice::Plan =
        serde_json::from_value(spec.parameters["voice"].clone()).unwrap();
    (job, spec, plan)
}

fn queue_and_publish_followups(storage: &Storage, meeting: &str, intent: &Intent) {
    let (job, spec, plan) = acquire_matching(storage, meeting, intent);
    let before_matching = storage.voice_context(meeting).unwrap();
    let features = plan
        .windows
        .iter()
        .cloned()
        .map(|w| (w, vec![1., 0.]))
        .collect();
    storage
        .publish_voice_result(&spec, &plan, features, &job.id)
        .unwrap();
    let after_matching = storage.voice_context(meeting).unwrap();
    assert_eq!(after_matching.book_hash, before_matching.book_hash);
    assert_eq!(after_matching.analysis_id, before_matching.analysis_id);
    assert_ne!(after_matching.working_hash, before_matching.working_hash);
    assert!(after_matching
        .matches
        .iter()
        .any(|m| m.state == "automatic"));
    storage.drain_post_analysis(&NEVER).unwrap();
    let db = storage.connection.lock().unwrap();
    assert_eq!(read(&db, &intent.id).unwrap().phase, "completed");
}

#[test]
fn registered_voice_completes_followups_after_analysis_is_saved() {
    let (_root, storage, meeting, _, intent) = fixture(false);
    let context = storage.voice_context(&meeting).unwrap();
    assert_eq!(context.analysis_id, intent.current_analysis_id);
    assert_eq!(context.working_hash, intent.working_hash);
    assert_eq!(context.book_hash, intent.policy.book_hash);
    queue_and_publish_followups(&storage, &meeting, &intent);
}

#[test]
fn registered_voice_completes_followups_after_source_audio_cleanup() {
    let (_root, storage, meeting, source, intent) = fixture(true);
    let before = storage.voice_context(&meeting).unwrap();
    assert!(!before.people[0].samples[0].source_available);
    assert_eq!(before.book_hash, intent.policy.book_hash);
    let legacy = {
        let db = storage.connection.lock().unwrap();
        let hash = voice::book_hash(&db).unwrap();
        assert_ne!(hash, before.book_hash);
        assert!(voice::matching_book_hash_matches(&db, &hash).unwrap());
        hash
    };
    storage.finish_pending_import_audio().unwrap();
    let after = storage.voice_context(&meeting).unwrap();
    assert!(after.people[0].samples[0].source_available, "{source}");
    assert_eq!(after.analysis_id, before.analysis_id);
    assert_eq!(after.working_hash, before.working_hash);
    {
        let db = storage.connection.lock().unwrap();
        assert!(!voice::matching_book_hash_matches(&db, &legacy).unwrap());
        assert_eq!(read(&db, &intent.id).unwrap().phase, intent.phase);
    }
    queue_and_publish_followups(&storage, &meeting, &intent);
    assert_eq!(after.book_hash, before.book_hash);
}

fn consolidation_fixture() -> (
    tempfile::TempDir,
    Storage,
    transcript_consolidation::Request,
    Intent,
) {
    let (root, storage, request) = crate::storage::transcript_consolidation::tests::fixture();
    crate::storage::voice::tests::seed_person(&storage, &request.meeting_id);
    let intent = {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        record_fixed(
            &tx,
            &request.meeting_id,
            &request.analysis_id,
            false,
            Err("テスト用".into()),
        )
        .unwrap();
        let id: String = tx
            .query_row(
                "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
                [&request.meeting_id],
                |r| r.get(0),
            )
            .unwrap();
        let state = read(&tx, &id).unwrap();
        tx.commit().unwrap();
        state
    };
    (root, storage, request, intent)
}

#[test]
fn registered_voice_keeps_matching_eligible_during_automatic_transcript_consolidation() {
    let (_root, storage, request, intent) = consolidation_fixture();
    let meeting = &request.meeting_id;
    let before = storage.voice_context(meeting).unwrap();
    assert_eq!(intent.phase, "matching_pending");
    assert_eq!(intent.current_analysis_id, before.analysis_id);
    assert_eq!(intent.working_hash, before.working_hash);
    let consolidated = storage.consolidate_transcript(&request).unwrap();
    assert!(consolidated.changed);
    {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        let (view, _, hash) = voice::working(&tx, meeting).unwrap();
        assert_eq!(voice::matching_book_hash(&tx).unwrap(), before.book_hash);
        let current = read(&tx, &intent.id).unwrap();
        assert_eq!(current.phase, intent.phase);
        assert_ne!(view.id, before.analysis_id);
        assert_ne!(hash, before.working_hash);
        current.check(&tx, &view.id, &hash).unwrap();
        assert_eq!(
            intent.check(&tx, &view.id, &hash).unwrap_err(),
            INPUT_CHANGED
        );
    }
    // 読み出し後に統合された意図を、古い版の失敗で停止しない。
    assert!(!storage
        .followup_phase(&intent, "stale", Some(INPUT_CHANGED))
        .unwrap());
    storage.drain_post_analysis(&NEVER).unwrap();
    let db = storage.connection.lock().unwrap();
    assert_eq!(read(&db, &intent.id).unwrap().phase, "completed");
}

#[test]
fn consolidation_keeps_user_edits_without_rebasing_the_pending_intent() {
    let (_root, storage, mut request, intent) = consolidation_fixture();
    let meeting = &request.meeting_id;
    let draft = save_user_edit(&storage, meeting);
    request.expected_draft = Some(DraftStamp {
        id: draft.id,
        lock_version: draft.lock_version,
    });
    let reply = storage.consolidate_transcript(&request).unwrap();
    assert!(reply.changed);
    assert!(reply.analysis.utterances[0]
        .effective_text
        .starts_with("利用者が変更した発言"));
    storage.drain_post_analysis(&NEVER).unwrap();
    assert!(storage.list_jobs(meeting).unwrap().is_empty());
    assert_eq!(
        storage.load_current_analysis(meeting).unwrap().unwrap().id,
        reply.analysis.id
    );
    let db = storage.connection.lock().unwrap();
    let current = read(&db, &intent.id).unwrap();
    assert_eq!(current.phase, "stale");
    assert_eq!(current.current_analysis_id, intent.current_analysis_id);
    assert_eq!(current.working_hash, intent.working_hash);
}

fn save_user_edit(storage: &Storage, meeting: &str) -> TranscriptDraft {
    let view = storage.load_current_analysis(meeting).unwrap().unwrap();
    let draft = storage.create_transcript_draft(meeting, &view.id).unwrap();
    let mut payload = draft.payload;
    let utterance = &view.utterances[0];
    payload.utterances.push(drafts::UtteranceEdit {
        utterance_id: utterance.id.clone(),
        effective_text: "利用者が変更した発言".into(),
        speaker_ids: utterance.speaker_ids.clone(),
    });
    storage
        .save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap()
}

#[test]
fn queued_matching_keeps_the_transcript_edit() {
    let (_root, storage, meeting, _, intent) = fixture(false);
    let (job, spec, plan) = acquire_matching(&storage, &meeting, &intent);
    let draft = save_user_edit(&storage, &meeting);
    assert_matching_rejected(&storage, &spec, &plan, &job.id);
    storage
        .finish_job(
            &job.id,
            job.completed_units,
            "failed",
            Some(job.kind.failure_code()),
        )
        .unwrap();
    storage.drain_post_analysis(&NEVER).unwrap();
    let db = storage.connection.lock().unwrap();
    assert_eq!(drafts::load_draft(&db, &meeting).unwrap(), Some(draft));
    assert_eq!(read(&db, &intent.id).unwrap().phase, "stale");
    let guidance: String = db
        .query_row(
            "SELECT error_message FROM post_analysis_intents WHERE id=?1",
            [&intent.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(guidance, INPUT_CHANGED);
}

fn assert_matching_rejected(
    storage: &Storage,
    spec: &JobSpec,
    plan: &crate::storage::voice::Plan,
    job: &str,
) {
    let features = plan
        .windows
        .iter()
        .cloned()
        .map(|window| (window, vec![1., 0.]))
        .collect();
    assert_eq!(
        storage
            .publish_voice_result(spec, plan, features, job)
            .unwrap_err(),
        "会議・編集・人物登録が変更されています。新しく照合してください",
    );
    assert!(storage
        .voice_context(&spec.meeting_id)
        .unwrap()
        .matches
        .is_empty());
}

fn assert_matching_rejected_after_sample_change(add_sample: bool) {
    let (_root, storage, meeting, _, intent) = fixture(false);
    let (job, spec, plan) = acquire_matching(&storage, &meeting, &intent);
    let before = storage.voice_context(&meeting).unwrap();
    let person = &before.people[0];
    let sample = &person.samples[0];
    if add_sample {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        let new_sample = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO voice_samples SELECT ?1,person_id,model_hash,extractor_version,dimension,vector,source_meeting_id,source_analysis_id,source_track_id,start_us,end_us,created_at FROM voice_samples WHERE id=?2",
            params![new_sample, sample.id],
        ).unwrap();
        tx.execute(
            "INSERT INTO voice_sample_audio(id,state) VALUES(?1,'unavailable')",
            [&new_sample],
        )
        .unwrap();
        tx.commit().unwrap();
    } else {
        storage
            .manage_voice_person(&person.id, person.version, None, Some(sample.id.clone()))
            .unwrap();
    }
    assert_matching_rejected(&storage, &spec, &plan, &job.id);
    let after = storage.voice_context(&meeting).unwrap();
    assert_ne!(after.book_hash, before.book_hash);
    assert_eq!(after.working_hash, before.working_hash);
}

#[test]
fn queued_matching_rejects_additional_voice_samples() {
    assert_matching_rejected_after_sample_change(true);
}

#[test]
fn queued_matching_rejects_removed_voice_samples() {
    assert_matching_rejected_after_sample_change(false);
}
