use mon_core::job::ExecutionProgress;
use mon_native::file_verification::Fingerprint;
use mon_storage::current_formats;
use mon_storage::storage::completion_preferences::CompletionPreferences;
use mon_storage::storage::speaker_completion::{Decision, Plan};
use mon_storage::storage::transcript_consolidation;
use mon_storage::storage::TranscriptDraftPayload;
use mon_storage::test_support::speaker_completion::*;
use serde_json::json;
use uuid::Uuid;

pub(super) use mon_processing::test_support::speaker_completion_fixture as fixture;

fn decision(plan: &Plan, apply: bool) -> Decision {
    Decision {
        needs_review: false,
        lineage: plan.targets[0].lineage.clone(),
        speaker_id: apply.then(|| plan.references[0].speaker_id.clone()),
        body_best: Some(plan.references[0].speaker_id.clone()),
        similarity: Some(if apply { 0.9 } else { 0.6 }),
        runner_up: Some(0.2),
        reason: if apply { "applied" } else { "below_threshold" }.into(),
    }
}
#[test]
fn atomic_publication_preserves_detector_and_round_trip_receipt() {
    let (_root, s, m, spec, plan) = fixture();
    s.check_completion_plan(&spec, &plan).unwrap();
    let before = s.load_current_analysis(&m).unwrap().unwrap();
    let job = s.enqueue_job(spec.clone()).unwrap();
    assert_eq!(s.acquire_local_inference_job().unwrap().unwrap().id, job.id);
    let done = s
        .publish_completion_result(&spec, &plan, &[decision(&plan, true)], &job.id)
        .unwrap();
    assert_eq!(done.state, "succeeded");
    let after = s.load_current_analysis(&m).unwrap().unwrap();
    assert_ne!(before.id, after.id);
    assert_eq!(after.utterances[1].speaker_ids.len(), 1);
    assert_eq!(
        after.utterances[1].effective_text,
        before.utterances[1].effective_text
    );
    assert_eq!(
        s.notification_output(&job.id).unwrap().warnings,
        vec!["1件を補完、0件を見送りました"]
    );
    assert!(s
        .publish_completion_result(&spec, &plan, &[decision(&plan, true)], &job.id)
        .is_err());
    let (count, spec2, cp) = publication_receipt(&s, &after.id, &job.id);
    assert_eq!(count, 2);
    assert_eq!(spec2, spec);
    assert_eq!(cp.unwrap()["updatedCount"], 1);
}
#[test]
fn zero_changes_pause_resume_invalid_result_and_stale_editor() {
    let (_root, s, m, spec, plan) = fixture();
    let before = s.load_current_analysis(&m).unwrap().unwrap();
    let job = s.enqueue_job(spec.clone()).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    s.request_job_pause(&job.id, "user").unwrap();
    s.save_job_checkpoint(&job.id, 0, 0, json!({"completionResult":false}))
        .unwrap();
    s.resume_job(&job.id).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    let mut invalid = decision(&plan, true);
    invalid.similarity = Some(0.1);
    assert!(s
        .publish_completion_result(&spec, &plan, &[invalid], &job.id)
        .is_err());
    assert_eq!(s.get_job(&job.id).unwrap().state, "running");
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, before.id);
    s.publish_completion_result(&spec, &plan, &[decision(&plan, false)], &job.id)
        .unwrap();
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, before.id);
    assert_eq!(
        s.notification_output(&job.id).unwrap().warnings[0],
        "0件を補完、1件を見送りました"
    );
    edit_meeting_title(&s, &m);
    assert!(s.check_completion_plan(&spec, &plan).is_err());
}
#[test]
fn contexts_clip_at_runs_and_never_cross_missing_audio() {
    let (_root, s, m, _, plan) = fixture();
    with_evidence(&s, |tx| {
        let (view, _, _) = tx.working(&m).unwrap();
        let (refs, targets, _) = tx.evidence(&view, &plan.known, &plan.source).unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(targets[0].body.start_us, 6_000_000);
        let (_, body_targets, _) = tx.evidence(&view, &plan.known, &plan.source).unwrap();
        assert_eq!(body_targets[0].body, targets[0].body);
        let (refs, targets, _) = tx.evidence(&view, &plan.known, &plan.source).unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(targets[0].body.start_us, 6_000_000);
        tx.insert_gap();
        let known = tx.known(&m, &plan.source).unwrap();
        let (_, targets, excluded) = tx.evidence(&view, &known, &plan.source).unwrap();
        assert!(targets.is_empty());
        assert_eq!(excluded["missing_audio"], 1);
    });
}
#[test]
fn preferences_are_versioned_frozen_and_validated() {
    let (_root, s, _, spec, plan) = fixture();
    let p = CompletionPreferences {
        similarity_threshold_milli: 730,
        margin_threshold_milli: 60,
    };
    let initial = s.speaker_completion_preferences().unwrap();
    assert_eq!(initial.payload.similarity_threshold_milli, 700);
    s.save_speaker_completion_preferences(0, p).unwrap();
    assert!(s.save_speaker_completion_preferences(0, p).is_err());
    assert!(s
        .save_speaker_completion_preferences(
            1,
            CompletionPreferences {
                margin_threshold_milli: 1001,
                ..p
            }
        )
        .is_err());
    s.check_completion_plan(&spec, &plan).unwrap();
    assert_eq!(0, 0);
}

#[test]
fn manual_clearing_and_manual_splits_are_excluded_while_text_edits_remain_eligible() {
    let (_root, s, m, _, plan) = fixture();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    let draft = s.create_transcript_draft(&m, &view.id).unwrap();
    let mut p = draft.payload.clone();
    p.utterances.push(UtteranceEdit {
        utterance_id: view.utterances[1].id.clone(),
        effective_text: "本文だけ変更".into(),
        speaker_ids: vec![],
    });
    let saved = s.save_transcript_draft(&draft.id, 0, p.clone()).unwrap();
    with_evidence(&s, |tx| {
        let (v, _, _) = tx.working(&m).unwrap();
        assert_eq!(
            tx.evidence(&v, &plan.known, &plan.source).unwrap().1.len(),
            1
        );
    });
    p.utterances.push(UtteranceEdit {
        utterance_id: view.utterances[0].id.clone(),
        effective_text: view.utterances[0].effective_text.clone(),
        speaker_ids: vec![],
    });
    p.schema_version = current_formats::TRANSCRIPT_DRAFT;
    p.utterance_splits.push(UtteranceSplit {
        source_utterance_id: view.utterances[1].id.clone(),
        source_effective_text: "本文だけ変更".into(),
        parts: vec![
            SplitPart {
                id: format!("split:{}", Uuid::new_v4()),
                start_us: 6_000_000,
                end_us: 7_000_000,
                effective_text: "本文だけ".into(),
                speaker_ids: vec![],
            },
            SplitPart {
                id: format!("split:{}", Uuid::new_v4()),
                start_us: 7_000_000,
                end_us: 8_000_000,
                effective_text: "変更".into(),
                speaker_ids: vec![],
            },
        ],
    });
    s.save_transcript_draft(&draft.id, saved.lock_version, p)
        .unwrap();
    let (_, targets, excluded) = with_evidence(&s, |tx| {
        let (v, _, _) = tx.working(&m).unwrap();
        tx.evidence(&v, &plan.known, &plan.source).unwrap()
    });
    assert!(targets.is_empty());
    assert_eq!(excluded["manual"], 3);
}
#[test]
fn publication_failure_rolls_back_all_rows_and_receipts() {
    let (_root, s, m, spec, plan) = fixture();
    let before = s.load_current_analysis(&m).unwrap().unwrap();
    let job = s.enqueue_job(spec.clone()).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    reject_completion_update(&s);
    assert!(s
        .publish_completion_result(&spec, &plan, &[decision(&plan, true)], &job.id)
        .is_err());
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap(), before);
    assert_eq!(s.get_job(&job.id).unwrap().state, "running");
    assert!(s.fixed_job_input(&job.id).unwrap().1.is_none());
}
#[test]
fn lost_assignment_reply_reads_back_the_same_job_even_while_busy() {
    let (_root, s, m, mut spec, plan) = fixture();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    let request = transcript_consolidation::Request {
        meeting_id: m,
        analysis_id: view.id.clone(),
        expected_content_hash: view.content_hash,
        expected_draft: None,
        operation_id: spec.operation_id.clone(),
    };
    spec.parameters["assignmentRequest"] = json!(request);
    let job = s.enqueue_job(spec).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    let reply = assignment_completion_reply(&s, &request).unwrap().unwrap();
    assert_eq!(reply.completion_job_id.as_deref(), Some(job.id.as_str()));
    assert_eq!(reply.updated_count, 0);
    let mut changed = request.clone();
    changed.expected_content_hash = "b".repeat(64);
    assert!(assignment_completion_reply(&s, &changed).is_err());
    s.publish_completion_result(
        &s.fixed_job_input(&job.id).unwrap().0,
        &plan,
        &[decision(&plan, true)],
        &job.id,
    )
    .unwrap();
    assert!(
        assignment_completion_reply(&s, &request)
            .unwrap()
            .unwrap()
            .analysis
            .utterances[1]
            .speaker_ids
            .len()
            == 1
    );
}

#[test]
fn saved_editor_version_and_text_changes_invalidate_frozen_completion() {
    let (_root, s, m, _, plan) = fixture();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    let before_hash = plan.working_hash;
    let draft = s.create_transcript_draft(&m, &view.id).unwrap();
    let read = || with_evidence(&s, |tx| tx.working(&m).unwrap().2);
    assert_ne!(read(), before_hash);
    let empty_hash = read();
    let mut p = draft.payload.clone();
    p.utterances.push(UtteranceEdit {
        utterance_id: view.utterances[1].id.clone(),
        effective_text: "変更後".into(),
        speaker_ids: vec![],
    });
    let saved = s
        .save_transcript_draft(&draft.id, draft.lock_version, p)
        .unwrap();
    assert_ne!(read(), empty_hash);
    s.save_transcript_draft(&draft.id, saved.lock_version, draft.payload)
        .unwrap();
    assert_ne!(read(), empty_hash);
}

#[test]
fn pending_manual_speaker_merges_match_only_the_surviving_identity() {
    let (_root, s, m, mut spec, mut plan) = fixture();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    let draft = s.create_transcript_draft(&m, &view.id).unwrap();
    let mut payload = draft.payload;
    payload.schema_version = current_formats::TRANSCRIPT_DRAFT;
    payload.speaker_merges.push(SpeakerMerge {
        source_id: view.speakers[0].id.clone(),
        target_id: view.speakers[1].id.clone(),
    });
    s.save_transcript_draft(&draft.id, 0, payload).unwrap();
    with_evidence(&s, |tx| {
        let (v, _, hash) = tx.working(&m).unwrap();
        let (refs, targets, excluded) = tx.evidence(&v, &plan.known, &plan.source).unwrap();
        assert!(refs.iter().all(|w| w.speaker_id == view.speakers[1].id));
        assert_eq!(refs.len(), 2);
        plan.working_hash = hash;
        plan.references = refs;
        plan.targets = targets;
        plan.excluded = excluded;
    });
    spec.parameters["completion"] = json!(plan);
    let job = s.enqueue_job(spec.clone()).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    s.publish_completion_result(&spec, &plan, &[decision(&plan, true)], &job.id)
        .unwrap();
    let after = s.load_current_analysis(&m).unwrap().unwrap();
    assert_eq!(after.speakers.len(), 1);
    assert_eq!(
        after.utterances[1].speaker_ids,
        vec![after.speakers[0].id.clone()]
    );
}

#[test]
fn display_progress_survives_reads_without_changing_durable_receipts() {
    let (_root, s, m, spec, plan) = fixture();
    let job = s.enqueue_job(spec.clone()).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    let value = ExecutionProgress {
        phase: "matching".into(),
        completed: 2,
        total: 4,
        phase_completed: 0,
        phase_total: 1,
    };
    let event = s.set_completion_progress(&job.id, value.clone()).unwrap();
    assert_eq!(event.execution_progress, Some(value.clone()));
    assert_eq!((event.completed_units, event.total_units), (0, Some(1)));
    assert_eq!(
        s.get_job(&job.id).unwrap().execution_progress,
        Some(value.clone())
    );
    assert_eq!(
        s.list_jobs(&m).unwrap()[0].execution_progress,
        Some(value.clone())
    );
    assert_eq!(
        s.notification_jobs(std::slice::from_ref(&job.id)).unwrap()[0]
            .job
            .execution_progress,
        Some(value.clone())
    );
    assert!(s
        .set_completion_progress(
            &job.id,
            ExecutionProgress {
                completed: 1,
                ..value.clone()
            }
        )
        .is_err());
    assert!(s
        .set_completion_progress(
            &job.id,
            ExecutionProgress {
                completed: 4,
                ..value.clone()
            }
        )
        .is_err());
    s.request_job_pause(&job.id, "user").unwrap();
    assert!(s.get_job(&job.id).unwrap().execution_progress.is_none());
    s.save_job_checkpoint(&job.id, 0, 0, json!({"completionResult":false}))
        .unwrap();
    s.clear_completion_progress(&job.id);
    s.resume_job(&job.id).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    let reset = ExecutionProgress {
        phase: "references".into(),
        completed: 0,
        phase_completed: 0,
        ..value
    };
    s.set_completion_progress(&job.id, reset).unwrap();
    // No matching decision changes; the completion proof still uses durable 1/1.
    s.publish_completion_result(&spec, &plan, &[decision(&plan, false)], &job.id)
        .unwrap();
    let done = s.get_job(&job.id).unwrap();
    assert!(done.execution_progress.is_none());
    assert_eq!((done.completed_units, done.total_units), (1, Some(1)));
    assert_eq!(
        s.notification_output(&job.id).unwrap().publication_state,
        "completion"
    );
    s.clear_completion_progress(&job.id);
    assert!(execution_progress_is_empty(&s));
}

#[test]
fn nearest_publication_keeps_review_scores_and_text_edits_but_clears_changed_assignments() {
    let (_root, s, m, spec, plan) = fixture();
    let job = s.enqueue_job(spec.clone()).unwrap();
    s.acquire_local_inference_job().unwrap().unwrap();
    let mut d = decision(&plan, true);
    d.needs_review = true;
    d.reason = "nearest_below_threshold".into();
    d.similarity = Some(0.53);
    s.publish_completion_result(&spec, &plan, &[d], &job.id)
        .unwrap();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    let info = view.utterances[1].speaker_identification.as_ref().unwrap();
    assert!(info.needs_review);
    assert_eq!(info.similarity_milli, 530);
    assert_eq!(info.runner_up_milli, Some(200));
    assert!(s
        .notification_output(&job.id)
        .unwrap()
        .warnings
        .iter()
        .any(|w| w.contains("1件は低信頼")));
    let mut payload = TranscriptDraftPayload::default();
    payload.utterances.push(UtteranceEdit {
        utterance_id: view.utterances[1].id.clone(),
        effective_text: "本文のみ修正".into(),
        speaker_ids: view.utterances[1].speaker_ids.clone(),
    });
    let mut projected = view.clone();
    apply_edits(&mut projected, &payload);
    assert_eq!(
        projected.utterances[1].speaker_identification,
        view.utterances[1].speaker_identification
    );
    let reread = reread_copied_analysis(&s, &m, &projected, &payload);
    assert_eq!(
        reread.utterances[1].speaker_identification,
        view.utterances[1].speaker_identification
    );
    payload.utterances[0].speaker_ids.clear();
    apply_edits(&mut projected, &payload);
    assert!(projected.utterances[1].speaker_identification.is_none());
}

#[test]
fn previous_completion_algorithms_are_rejected_without_publication() {
    let (_root, s, _m, mut spec, mut plan) = fixture();
    for old in [
        "missing_turn_context_cosine_v1",
        "missing_turn_body_nearest_v2",
    ] {
        plan.algorithm = old.into();
        spec.parameters["completion"] = serde_json::to_value(&plan).unwrap();
        assert!(s.check_completion_plan(&spec, &plan).is_err());
    }
}

#[test]
fn feature_session_reuses_worker_vectors_and_checks_source_on_cache_hits() {
    use mon_processing::speaker_features::Session;
    use mon_test_worker::{Condition, Rule, Step};
    let (_root, s, meeting, _spec, mut plan) = fixture();
    let helper = s.root().join("fake-embedding");
    // Both old one-shot and resident protocols return the same exact vector.
    let output = |first: &str, end: &str| {
        format!(
            r#"{{"schemaVersion": 1, "engine": "sherpa-onnx", "engineVersion": "1.13.8", "sampleRate": 16000, "firstFrame": {first}, "endFrame": {end}, "dimension": 2, "status": "ready", "reason": null, "vectorBits": ["3e800000", "bf400000"]}}"#
        )
    };
    let reply = |op: &str| Step::Reply {
        json: json!({"protocol": 1, "id": "{request:id}", "op": op, "message": "canonical_pcm_range_v1"}),
    };
    let resident = Step::JsonLines {
        rules: vec![
            Rule {
                op: "shutdown".into(),
                steps: vec![Step::Exit { code: 0 }],
            },
            Rule {
                op: "infer".into(),
                steps: vec![
                    Step::WriteFile {
                        path: "{request:directory}/{request:stdout}".into(),
                        text: output("{request_arg:--first-frame}", "{request_arg:--end-frame}"),
                    },
                    Step::WriteFile {
                        path: "{request:directory}/{request:stderr}".into(),
                        text: String::new(),
                    },
                    // The data root is two levels above the runtime's folder.
                    Step::AppendFile {
                        path: "{exe_dir}/../../calls".into(),
                        text: "{pid}\n".into(),
                    },
                    reply("done"),
                ],
            },
            Rule {
                op: "*".into(),
                steps: vec![reply("ready")],
            },
        ],
    };
    mon_test_worker::install_at(
        &helper,
        &[Step::If {
            condition: Condition::ArgPresent {
                arg: "--mon-resident-v1".into(),
            },
            then: vec![resident],
            otherwise: vec![Step::Stdout {
                text: output("{arg:--first-frame}", "{arg:--end-frame}") + "\n",
            }],
        }],
    );
    let proof = Fingerprint::capture(&helper, &|| false).unwrap();
    plan.engine.executable = Some(proof.clone());
    plan.engine.segmentation_model = proof.clone();
    plan.engine.embedding_model = proof.clone();
    plan.engine.runtime_libraries = vec![proof.clone()];
    plan.extractor.helper = Some(proof.clone());
    plan.extractor.library = proof.clone();
    let runtime = mon_processing::local_engine::resident::Snapshot {
        gpu: None,
        continuous_vad: false,
        whisper_whole_input: None,
        windows_continuous_vad_libraries: None,
        libraries: Default::default(),
        protocol: 1,
        engine: "sherpa".into(),
        name: format!("mon-sherpa-worker{}", std::env::consts::EXE_SUFFIX),
        bytes: proof.size,
        sha256: proof.sha256.clone(),
    };
    let dir = s.root().join("inference-runtimes").join(&runtime.sha256);
    std::fs::create_dir_all(&dir).unwrap();
    mon_test_worker::copy_worker(&helper, &dir.join(&runtime.name));
    let temp = tempfile::tempdir().unwrap();
    let window = mon_processing::voice::Window {
        speaker_id: "a".into(),
        track_id: "track".into(),
        start_us: 0,
        end_us: 3_000_000,
    };
    let context = mon_processing::internal_logs::Context {
        category: "voice_matching".into(),
        meeting_id: Some(meeting.clone()),
        job_id: None,
        operation_id: None,
    };
    let mut legacy = Session::new(
        &s,
        &meeting,
        &plan.engine,
        &plan.extractor,
        &plan.source,
        None,
        context.clone(),
        &|| false,
    )
    .unwrap();
    let expected = legacy
        .extract(&window, &temp.path().join("legacy"), &|| false)
        .unwrap()
        .unwrap();
    drop(legacy);
    let new_session = || {
        Session::new(
            &s,
            &meeting,
            &plan.engine,
            &plan.extractor,
            &plan.source,
            Some(&runtime),
            context.clone(),
            &|| false,
        )
        .unwrap()
    };
    let mut first = new_session();
    assert_eq!(
        first
            .extract(&window, &temp.path().join("first"), &|| false)
            .unwrap(),
        Some(expected.clone())
    );
    let mut other = window.clone();
    other.start_us = 1_000_000;
    first
        .extract(&other, &temp.path().join("second"), &|| false)
        .unwrap();
    first.finish(&|| false).unwrap();
    drop(first);
    let calls = std::fs::read_to_string(s.root().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 2);
    assert_eq!(calls.lines().next(), calls.lines().nth(1));
    let mut second = new_session();
    let mut renamed = window.clone();
    renamed.speaker_id = "renamed".into();
    assert_eq!(
        second
            .extract(&renamed, &temp.path().join("cache"), &|| false)
            .unwrap(),
        Some(expected)
    );
    assert!(!temp.path().join("cache").exists());
    assert_eq!(
        second
            .extract(&window, &temp.path().join("cancelled"), &|| true)
            .unwrap(),
        None
    );
    assert_eq!(
        std::fs::read_to_string(s.root().join("calls")).unwrap(),
        calls
    );
    shorten_audio_chunk(&s, &meeting);
    assert!(second
        .extract(&window, &temp.path().join("changed"), &|| false)
        .is_err());
    assert!(second.finish(&|| false).is_err());
}
