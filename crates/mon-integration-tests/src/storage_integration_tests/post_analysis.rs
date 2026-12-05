use mon_storage::storage::{JobKind, JobSpec, Storage};
use mon_storage::test_support::{post_analysis::*, post_analysis_voice::*};
use std::path::Path;
fn saved(root: &Path) -> (Storage, String) {
    let (storage, meeting) = super::analysis_flow::fixture(root);
    save_analysis(&storage, &meeting);
    (storage, meeting)
}

fn save_analysis(storage: &Storage, meeting: &str) {
    storage.ensure_analysis_flow(meeting).unwrap();
    for _ in 0..2 {
        mon_processing::analysis_flow::advance(storage, &|| false, &|_| {}).unwrap();
        let job = storage.acquire_local_inference_job().unwrap().unwrap();
        match job.kind {
            JobKind::Transcription => {
                mon_processing::transcription::process(storage, &job.id, &|| false, &|_| {})
                    .unwrap();
            }
            JobKind::Diarization => {
                mon_processing::diarization::process(storage, &job.id, &|| false, &|_| {}).unwrap();
            }
            _ => panic!("unexpected fixture job"),
        }
    }
    mon_processing::analysis_flow::advance(storage, &|| false, &|_| {}).unwrap();
}

#[test]
fn automatic_analysis_saves_followup_for_an_existing_voice_registry() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = super::analysis_flow::fixture(root.path());
    mon_storage::test_support::voice::seed_person(&storage, &meeting);
    save_analysis(&storage, &meeting);
    let context = storage.voice_context(&meeting).unwrap();
    assert_eq!(context.people[0].samples.len(), 1);
    storage.drain_post_analysis(&|| false).unwrap();
    let intent = intent_for_meeting(&storage, &meeting);
    assert_eq!(intent.current_analysis_id, context.analysis_id);
    assert_eq!(intent.working_hash, context.working_hash);
    assert_eq!(intent.policy.book_hash, context.book_hash);
    // 既存の文字起こしフィクスチャの発言は照合に必要な1秒に満たない。
    assert!(context.windows.is_empty());
    assert_eq!(intent.phase, "completed");
}
#[test]
fn saved_transcript_and_one_frozen_intent_survive_reopen_without_callback() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    let original = storage.load_current_analysis(&meeting).unwrap().unwrap();
    let first = intent_for_meeting(&storage, &meeting);
    let id = first.id.clone();
    let mut changed = first.policy.completion;
    changed.similarity_threshold_milli = 500;
    storage
        .save_speaker_completion_preferences(0, changed)
        .unwrap();
    assert!(replace_intent_spec(&storage, &id).is_err());
    drop(storage);
    let reopened = Storage::open(root.path().to_owned()).unwrap();
    let next = read_intent(&reopened, &id).unwrap();
    assert_eq!(next.analysis_id, original.id);
    assert_eq!(next.policy.completion, first.policy.completion);
    assert_eq!(meeting_intent_count(&reopened, &meeting), 1);
}
#[test]
fn job_registration_and_intent_acknowledgement_are_atomic() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    let initial = intent_for_meeting(&storage, &meeting);
    update_intent_phase_by_id(&storage, &initial.id, "completion_pending");
    let intent = read_intent(&storage, &initial.id).unwrap();
    let id = intent.id.clone();
    let hash = analysis_hash(&storage, &intent.current_analysis_id);
    let spec = JobSpec {
        meeting_id: meeting,
        input_analysis_id: Some(intent.current_analysis_id.clone()),
        kind: JobKind::SpeakerCompletion,
        operation_id: intent.completion_operation_id.clone(),
        input_hash: hash,
        profile_snapshot: serde_json::json!({}),
        parameters: serde_json::json!({"completion":{"schemaVersion":COMPLETION}}),
        total_units: Some(1),
    };
    enqueue_and_ack(&storage, &intent, &spec, false);
    assert_eq!(
        read_intent(&storage, &id).unwrap().phase,
        "completion_pending"
    );
    assert_eq!(
        jobs_for_operation(&storage, &intent.completion_operation_id),
        0
    );
    enqueue_and_ack(&storage, &intent, &spec, true);
    assert_eq!(
        read_intent(&storage, &id).unwrap().phase,
        "completion_enqueued"
    );
    assert_eq!(
        jobs_for_operation(&storage, &intent.completion_operation_id),
        1
    );
}
#[test]
fn followup_backup_keeps_current_transcript_without_job_or_intent_history() {
    let root = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    let source_analysis = storage.load_current_analysis(&meeting).unwrap().unwrap().id;
    let path = output.path().join("followups.monbackup");
    storage.create_backup_archive(&path, &|| false).unwrap();
    let target = tempfile::tempdir().unwrap();
    let restored = Storage::open(target.path().into()).unwrap();
    let prepared = restored
        .prepare_additive_restore(&path, &|| false, &|_| {})
        .unwrap();
    prepared
        .publish(
            &restored,
            &prepared.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    validate_intents(&restored).unwrap();
    assert_eq!(intent_count(&restored), 0);
    let restored_meeting = restored.list_meetings().unwrap().remove(0).id;
    assert_ne!(restored_meeting, meeting);
    assert_ne!(
        restored
            .load_current_analysis(&restored_meeting)
            .unwrap()
            .unwrap()
            .id,
        source_analysis
    );
    restored.drain_post_analysis(&|| false).unwrap();
    assert!(restored.list_jobs(&restored_meeting).unwrap().is_empty());
}
#[test]
fn drain_is_idempotent_after_restart_and_cancellation_preserves_pending_work() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    mark_matching_pending(&storage, &meeting);
    storage.drain_post_analysis(&|| true).unwrap();
    assert_eq!(intent_phase(&storage, &meeting), "matching_pending");
    drop(storage);
    let reopened = Storage::open(root.path().into()).unwrap();
    reopened.drain_post_analysis(&|| false).unwrap();
    reopened.drain_post_analysis(&|| false).unwrap();
    assert_eq!(intent_phase(&reopened, &meeting), "completed");
    assert_eq!(meeting_intent_count(&reopened, &meeting), 1);
}
#[test]
fn reversible_meeting_reservation_pauses_without_poisoning_the_intent() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    mark_matching_pending(&storage, &meeting);
    storage.reserve_meeting_deletion(&meeting).unwrap();
    storage.drain_post_analysis(&|| false).unwrap();
    assert_eq!(intent_phase(&storage, &meeting), "matching_pending");
    storage.release_meeting_deletion(&meeting).unwrap();
    storage.drain_post_analysis(&|| false).unwrap();
    assert_eq!(intent_phase(&storage, &meeting), "completed");
}
#[test]
fn concurrent_publication_and_worker_drains_do_not_poison_or_duplicate_an_intent() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Barrier,
    };
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    mark_matching_pending(&storage, &meeting);
    let storage = Arc::new(storage);
    let entered = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let child = {
        let storage = storage.clone();
        let entered = entered.clone();
        let resume = resume.clone();
        std::thread::spawn(move || {
            let first = AtomicBool::new(true);
            storage.drain_post_analysis(&|| {
                if first.swap(false, Ordering::SeqCst) {
                    entered.wait();
                    resume.wait();
                }
                false
            })
        })
    };
    entered.wait();
    storage.drain_post_analysis(&|| true).unwrap();
    let waiting = Arc::new(Barrier::new(2));
    let follower = {
        let storage = storage.clone();
        let waiting = waiting.clone();
        std::thread::spawn(move || {
            let first = AtomicBool::new(true);
            storage.drain_post_analysis(&|| {
                if first.swap(false, Ordering::SeqCst) {
                    waiting.wait();
                }
                false
            })
        })
    };
    waiting.wait();
    assert_eq!(intent_phase(&storage, &meeting), "matching_pending");
    resume.wait();
    child.join().unwrap().unwrap();
    follower.join().unwrap().unwrap();
    assert_eq!(intent_phase(&storage, &meeting), "completed");
    assert_eq!(meeting_intent_count(&storage, &meeting), 1);
}
#[test]
fn eligible_completion_uses_its_own_hash_domain_and_the_intent_voice_guard() {
    let (root, storage, meeting, _, mut plan) =
        mon_processing::test_support::speaker_completion_fixture();
    let proof = |name: &str| {
        let path = root.path().join(name);
        std::fs::write(&path, name).unwrap();
        mon_native::file_verification::Fingerprint::capture_retained(&path, &|| false).unwrap()
    };
    plan.engine.executable = proof("sherpa-cli");
    plan.engine.segmentation_model = proof("seg.onnx");
    plan.engine.embedding_model = proof("emb.onnx");
    plan.engine.runtime_libraries = vec![proof("runtime.dylib")];
    plan.extractor.library = plan.engine.runtime_libraries[0].clone();
    plan.extractor.helper = proof("extractor");
    let intent = record_execution_intent(&storage, &meeting, None, &plan, None);
    let first = enqueue_completion_intent(&storage, &intent)
        .unwrap()
        .unwrap();
    assert_eq!(first.operation_id, intent.completion_operation_id);
    assert_eq!(first.kind, JobKind::SpeakerCompletion);
    let current = read_intent(&storage, &intent.id).unwrap();
    assert_eq!(current.phase, "completion_enqueued");
    storage.drain_post_analysis(&|| false).unwrap();
    assert_eq!(
        storage
            .list_jobs(&meeting)
            .unwrap()
            .iter()
            .filter(|job| job.kind == JobKind::SpeakerCompletion)
            .count(),
        1
    );
}
#[test]
fn unmanaged_execution_conditions_are_excluded_from_current_backup() {
    let (_root, storage, meeting, spec, plan) =
        mon_processing::test_support::speaker_completion_fixture();
    record_execution_intent(
        &storage,
        &meeting,
        spec.input_analysis_id.as_deref(),
        &plan,
        None,
    );
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("unmanaged.monbackup");
    storage.create_backup_archive(&path, &|| false).unwrap();
    let target = tempfile::tempdir().unwrap();
    let restored = Storage::open(target.path().into()).unwrap();
    let prepared = restored
        .prepare_additive_restore(&path, &|| false, &|_| {})
        .unwrap();
    prepared
        .publish(
            &restored,
            &prepared.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    validate_intents(&restored).unwrap();
    assert_eq!(intent_count(&restored), 0);
    assert_eq!(job_count(&restored), 0);
}
#[test]
fn concurrently_deleted_intent_is_skipped_without_poisoning_the_drain() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    mark_matching_pending(&storage, &meeting);
    let first = AtomicBool::new(true);
    storage
        .drain_post_analysis(&|| {
            if first.swap(false, Ordering::SeqCst) {
                delete_intents(&storage, &meeting);
            }
            false
        })
        .unwrap();
    assert!(storage.load_current_analysis(&meeting).unwrap().is_some());
}
#[test]
fn completion_publication_commits_the_next_intent_before_any_callback_or_restart() {
    let (root, storage, meeting, mut spec, plan) =
        mon_processing::test_support::speaker_completion_fixture();
    let analysis = spec.input_analysis_id.clone().unwrap();
    let intent =
        record_execution_intent(&storage, &meeting, Some(&analysis), &plan, Some(&mut spec));
    let job = storage.acquire_local_inference_job().unwrap().unwrap();
    let old_snapshot = read_intent(&storage, &intent.id).unwrap();
    let decision = mon_storage::storage::speaker_completion::Decision {
        needs_review: false,
        lineage: plan.targets[0].lineage.clone(),
        speaker_id: Some(plan.references[0].speaker_id.clone()),
        body_best: Some(plan.references[0].speaker_id.clone()),
        similarity: Some(0.95),
        runner_up: Some(0.1),
        reason: "applied".into(),
    };
    storage
        .publish_completion_result(&spec, &plan, &[decision], &job.id)
        .unwrap();
    // Simulate a drain that read completion_enqueued just before the
    // publisher committed the matching handoff in another thread.
    advance_followup(&storage, &old_snapshot).unwrap();
    assert_eq!(
        read_intent(&storage, &intent.id).unwrap().phase,
        "matching_pending"
    );
    let output = storage.load_current_analysis(&meeting).unwrap().unwrap().id;
    assert_ne!(output, intent.current_analysis_id);
    drop(storage);
    let reopened = Storage::open(root.path().into()).unwrap();
    {
        let next = read_intent(&reopened, &intent.id).unwrap();
        assert_eq!(next.phase, "matching_pending");
        assert_eq!(next.current_analysis_id, output);
        validate_intents(&reopened).unwrap();
    }
    reopened.drain_post_analysis(&|| false).unwrap();
    assert_eq!(
        read_intent(&reopened, &intent.id).unwrap().phase,
        "completed"
    );
}
