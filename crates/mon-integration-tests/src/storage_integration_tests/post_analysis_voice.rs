use mon_storage::storage::transcript_consolidation;
use mon_storage::storage::{DraftStamp, JobKind, JobSnapshot, JobSpec, Storage, TranscriptDraft};
use mon_storage::test_support::{
    never_cancelled as NEVER, post_analysis_voice::*, speaker_completion::UtteranceEdit,
};

fn fixture(cleanup_pending: bool) -> (tempfile::TempDir, Storage, String, String, Intent) {
    let (root, storage, meeting, spec, mut plan) = super::speaker_completion::fixture();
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

    let (source, _, _) = pending_wav(&storage, "voice-source");
    if cleanup_pending {
        pause_source_cleanup(&storage);
        assert!(storage
            .finalize_audio_import(&source.id)
            .unwrap_err()
            .contains("synthetic cleanup pause"));
        resume_source_cleanup(&storage);
    } else {
        storage.finalize_audio_import(&source.id).unwrap();
    }
    let intent = seed_completion_intent(&storage, &meeting, &source.meeting_id, spec, plan);
    (root, storage, meeting, source.meeting_id, intent)
}

fn acquire_matching(
    storage: &Storage,
    meeting: &str,
    intent: &Intent,
) -> (JobSnapshot, JobSpec, mon_storage::storage::voice::Plan) {
    storage.drain_post_analysis(&NEVER).unwrap();
    let completion = {
        let state = read_intent(&storage, &intent.id).unwrap();
        assert_eq!(
            state.phase, "completion_enqueued",
            "後続処理を開始できませんでした"
        );
        state
    };
    let job = storage.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(Some(&job.id), completion.completion_job_id.as_ref());
    let (spec, _) = storage.fixed_job_input(&job.id).unwrap();
    let plan: mon_storage::storage::speaker_completion::Plan =
        serde_json::from_value(spec.parameters["completion"].clone()).unwrap();
    let speaker = plan.references[0].speaker_id.clone();
    let result = mon_storage::storage::speaker_completion::Decision {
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
        let state = read_intent(&storage, &intent.id).unwrap();
        assert_eq!(state.phase, "matching_pending");
        assert_eq!(state.current_analysis_id, before_matching.analysis_id);
        assert_eq!(state.working_hash, before_matching.working_hash);
    }

    storage.drain_post_analysis(&NEVER).unwrap();
    let job = storage.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, JobKind::VoiceMatching);
    assert_eq!(job.operation_id, intent.matching_operation_id);
    let (spec, _) = storage.fixed_job_input(&job.id).unwrap();
    let plan: mon_storage::storage::voice::Plan =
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
    assert_eq!(
        read_intent(&storage, &intent.id).unwrap().phase,
        "completed"
    );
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
        let hash = book_hash(&storage).unwrap();
        assert_ne!(hash, before.book_hash);
        assert!(matches_book_hash(&storage, &hash).unwrap());
        hash
    };
    storage.finish_pending_import_audio().unwrap();
    let after = storage.voice_context(&meeting).unwrap();
    assert!(after.people[0].samples[0].source_available, "{source}");
    assert_eq!(after.analysis_id, before.analysis_id);
    assert_eq!(after.working_hash, before.working_hash);
    {
        assert!(!matches_book_hash(&storage, &legacy).unwrap());
        assert_eq!(
            read_intent(&storage, &intent.id).unwrap().phase,
            intent.phase
        );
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
    prepare_consolidation_intent()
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
    with_intents(&storage, |tx| {
        let (view, _, hash) = tx.working(meeting).unwrap();
        assert_eq!(tx.matching_book_hash().unwrap(), before.book_hash);
        let current = tx.read(&intent.id).unwrap();
        assert_eq!(current.phase, intent.phase);
        assert_ne!(view.id, before.analysis_id);
        assert_ne!(hash, before.working_hash);
        tx.check(&current, &view.id, &hash).unwrap();
        assert_eq!(
            tx.check(&intent, &view.id, &hash).unwrap_err(),
            INPUT_CHANGED
        );
    });
    // 読み出し後に統合された意図を、古い版の失敗で停止しない。
    assert!(!followup_phase(&storage, &intent, "stale", Some(INPUT_CHANGED)).unwrap());
    storage.drain_post_analysis(&NEVER).unwrap();
    assert_eq!(
        read_intent(&storage, &intent.id).unwrap().phase,
        "completed"
    );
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
    let current = read_intent(&storage, &intent.id).unwrap();
    assert_eq!(current.phase, "stale");
    assert_eq!(current.current_analysis_id, intent.current_analysis_id);
    assert_eq!(current.working_hash, intent.working_hash);
}

fn save_user_edit(storage: &Storage, meeting: &str) -> TranscriptDraft {
    let view = storage.load_current_analysis(meeting).unwrap().unwrap();
    let draft = storage.create_transcript_draft(meeting, &view.id).unwrap();
    let mut payload = draft.payload;
    let utterance = &view.utterances[0];
    payload.utterances.push(UtteranceEdit {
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
    assert_eq!(
        storage.load_transcript_draft(&meeting).unwrap(),
        Some(draft)
    );
    assert_eq!(read_intent(&storage, &intent.id).unwrap().phase, "stale");
    let guidance = intent_error(&storage, &intent.id);
    assert_eq!(guidance, INPUT_CHANGED);
}

fn assert_matching_rejected(
    storage: &Storage,
    spec: &JobSpec,
    plan: &mon_storage::storage::voice::Plan,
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
        duplicate_sample(&storage, &sample.id);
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
