use mon_processing::{analysis_flow, diarization, transcription};
use mon_storage::storage::test_support::content_hashes;
use mon_storage::storage::{
    analysis_flows::{
        regeneration::{Publication, SeparationRequest},
        AnalysisFlow,
    },
    AnalysisPreferences, DiarizationPreferences, MinutesJobRequest, Storage, TranscriptDraft,
};
use mon_storage::test_support::{
    analysis_flow::*, diarization::extraction_fixture, speaker_completion::UtteranceEdit,
    voice::SpeakerNameEdit,
};
use mon_test_worker::Step;
use std::path::Path;
use uuid::Uuid;
mod follow_up_notification;
mod legacy;
pub(super) mod regeneration;
mod separation;
mod superseded;

pub(super) fn fixture(root: &Path) -> (Storage, String) {
    let (s, m) = pending_fixture(root);
    publish_single_wav(&s, &m).unwrap();
    (s, m)
}
fn pending_fixture(root: &Path) -> (Storage, String) {
    pending_fixture_with_turns(root, "0.000 -- 4.000 speaker_00\n")
}
/// `turns` は、話者分離の試験用のワーカーが返す話者の区間。
fn pending_fixture_with_turns(root: &Path, turns: &str) -> (Storage, String) {
    let (s, m, w) = pending_recording(root, 4);
    let mut p = AnalysisPreferences::default();
    p.standard.executable_path = w.executable.as_ref().unwrap().path.to_str().unwrap().into();
    p.standard.model_path = w.model.path.to_str().unwrap().into();
    p.standard.backend =
        w.backend
            .as_ref()
            .map(|backend| mon_models::engine::asr::BackendPreferences {
                id: backend.id.clone(),
                files: backend
                    .files
                    .iter()
                    .map(|(slot, file)| (slot.clone(), file.path.to_str().unwrap().into()))
                    .collect(),
            });
    p.standard.vad_model_path = w
        .vad_model
        .as_ref()
        .map(|file| file.path.to_str().unwrap().into());
    p.standard.threads = 1;
    s.save_analysis_preferences(0, p).unwrap();
    let fail = Step::ExitIfExists {
        path: root.join("fail-diarization"),
        code: 42,
    };
    let cli = mon_test_worker::install(
        root,
        "sherpa-cli",
        &[fail.clone(), Step::Stdout { text: turns.into() }],
    );
    let seg = root.join("seg.onnx");
    let emb = root.join("emb.onnx");
    std::fs::write(&seg, b"segmentation").unwrap();
    std::fs::write(&emb, b"embedding").unwrap();
    let proof = |p: &Path| {
        mon_native::file_verification::Fingerprint::capture(
            p,
            &mon_storage::storage::test_support::never_cancelled,
        )
        .unwrap()
    };
    let library = extraction_fixture(root);
    let engine = mon_models::engine::sherpa::SherpaConfig {
        executable: Some(proof(&cli)),
        segmentation_model: proof(&seg),
        embedding_model: proof(&emb),
        runtime_libraries: vec![library.clone()],
        threads: 1,
        cluster_threshold_milli: DiarizationPreferences::default()
            .standard
            .cluster_threshold_milli,
        window_shift_milli: 100,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
        backend: None,
    };
    let output = format!("{}\nStarted\n{turns}", engine.expected_header(None));
    // The header echoes the speaker count that the product passes.
    mon_test_worker::set_steps(
        &cli,
        &[
            fail,
            Step::Stdout {
                text: output.replace(
                    "num_clusters=-1",
                    "num_clusters={arg:--clustering.num-clusters=}",
                ),
            },
        ],
    );
    let mut p = DiarizationPreferences::default();
    p.standard.executable_path = cli.to_str().unwrap().into();
    p.standard.segmentation_model_path = seg.to_str().unwrap().into();
    p.standard.embedding_model_path = emb.to_str().unwrap().into();
    p.standard.threads = 1;
    p.standard.runtime_library_paths = vec![library.path.to_str().unwrap().into()];
    s.save_diarization_preferences(0, p).unwrap();
    (s, m)
}
fn advance(s: &Storage) {
    analysis_flow::advance(
        s,
        &mon_storage::storage::test_support::never_cancelled,
        &|_| {},
    )
    .unwrap();
}
fn transcribe(s: &Storage) -> String {
    let job = s.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, "transcription");
    transcription::process(
        s,
        &job.id,
        &mon_storage::storage::test_support::never_cancelled,
        &|_| {},
    )
    .unwrap()
    .unwrap()
}
fn diarize(s: &Storage) -> String {
    let job = s.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, "diarization");
    diarization::process(
        s,
        &job.id,
        &mon_storage::storage::test_support::never_cancelled,
        &|_| {},
    )
    .unwrap()
    .unwrap()
}

fn never() -> impl Fn() -> bool {
    || false
}
/// 保存後の自動の文字起こしを終わらせ、公開した解析版を返す。
fn transcribe_meeting(s: &Storage, meeting: &str) -> String {
    s.ensure_analysis_flow(meeting).unwrap();
    advance(s);
    let output = transcribe(s);
    advance(s);
    let flow = s.analysis_flow(meeting).unwrap().unwrap();
    assert_eq!(flow.stage, "review", "{:?}", flow.error_message);
    assert!(flow.diarization_job.is_none());
    output
}
fn separation_request(s: &Storage, meeting: &str, num_speakers: Option<u32>) -> SeparationRequest {
    SeparationRequest {
        meeting_id: meeting.into(),
        operation_id: Uuid::new_v4().to_string(),
        expected: s.regeneration_admission(meeting).unwrap(),
        num_speakers,
    }
}
/// 「話者分離を実行」を受け付けて、反映を待つ状態まで進める。
fn run_separation(s: &Storage, meeting: &str, num_speakers: Option<u32>) -> AnalysisFlow {
    analysis_flow::separate(s, &separation_request(s, meeting, num_speakers), &never()).unwrap();
    advance(s);
    diarize(s);
    advance(s);
    let flow = s.analysis_flow(meeting).unwrap().unwrap();
    assert!(flow.ready_to_publish, "{:?}", flow.error_message);
    flow
}
fn publish(s: &Storage, flow: &AnalysisFlow) -> Result<Publication, String> {
    s.publish_regenerated_flow(&flow.meeting_id, &flow.id, flow.lock_version, None, || {
        analysis_flow::prepare_followup(s)
    })
}
fn separate_meeting(s: &Storage, meeting: &str) -> String {
    let flow = run_separation(s, meeting, None);
    publish(s, &flow).unwrap().published_for_test().unwrap();
    s.load_current_analysis(meeting).unwrap().unwrap().id
}
fn separated(s: &Storage, meeting: &str) -> bool {
    s.load_current_analysis_presentation(meeting)
        .unwrap()
        .unwrap()
        .speakers_separated
}

#[test]
fn imported_meeting_uses_global_settings_not_import_profile() {
    let root = tempfile::tempdir().unwrap();
    let (s, old) = fixture(root.path());
    let options = mon_media::import::ImportOptions { num_speakers: None };
    let (import, _, _) = pending_configured_import(&s, "global-import", &options);
    s.finalize_audio_import(&import.id).unwrap();
    let m = import.meeting_id;
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.profile, "standard");
    assert_eq!(flow.plan.as_ref().unwrap()["profile"], "standard");
    assert!(flow.plan.as_ref().unwrap().get("sherpa").is_none());
    let output = transcribe(&s);
    advance(&s);
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, output);
    assert!(s.list_jobs(&old).unwrap().is_empty());
}

#[test]
fn imported_audio_saves_utterances_without_diarization_and_freezes_explicit_minutes_input() {
    let root = tempfile::tempdir().unwrap();
    let (s, old_meeting) = fixture(root.path());
    let before = s.get_meeting(&old_meeting).unwrap().unwrap();
    let (import, _, _) = pending_import(&s, "imported-flow");
    s.finalize_audio_import(&import.id).unwrap();
    let m = import.meeting_id;
    assert_eq!(s.get_meeting(&m).unwrap().unwrap().lifecycle, "imported");
    advance(&s);
    let text = transcribe(&s);
    assert!(s.load_current_analysis(&m).unwrap().is_none());
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "review");
    assert!(flow.diarization_job.is_none());
    assert_eq!(
        flow.transcription_job.unwrap().output_analysis_id,
        Some(text.clone())
    );
    let published = s.load_current_analysis(&m).unwrap().unwrap();
    assert_eq!(published.id, text);
    assert_eq!(published.utterances[0].effective_text, "点検日です");
    assert!(published.speakers.is_empty());
    assert!(published.utterances[0].speaker_ids.is_empty());
    assert!(!separated(&s, &m));
    advance(&s);
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1); // No automatic diarization or minutes.
    let current = s.get_meeting(&m).unwrap().unwrap();
    let job = enqueue_minutes_job(
        &s,
        MinutesJobRequest {
            meeting_id: m.clone(),
            operation_id: "imported-minutes".into(),
            expected_analysis_id: text.clone(),
            expected_content_hash: published.content_hash,
            expected_meeting_lock_version: current.lock_version,
            expected_draft: None,
        },
        serde_json::json!({"engine":"protocol-fixture"}),
        serde_json::json!({"schemaVersion":9}),
        Some(1),
    )
    .unwrap();
    let fixed = s.load_minutes_input(&job.id).unwrap();
    assert_ne!(fixed.analysis.id, text); // A private immutable input revision.
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    assert_eq!(fixed.analysis.utterances[0].effective_text, "点検日です");
    assert_eq!(s.get_meeting(&old_meeting).unwrap().unwrap(), before);
    assert!(s.list_jobs(&old_meeting).unwrap().is_empty());
}

#[test]
fn requested_separation_freezes_job_conditions_and_saves_speakers_without_adoption() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let text = transcribe_meeting(&s, &m);
    let accepted =
        analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap();
    assert_eq!(accepted.stage, "diarization");
    assert!(accepted.transcription_job.is_none());
    let plan = accepted.plan.clone();
    assert!(plan.as_ref().unwrap().get("whisper").is_none());
    // Later settings must not change the engine of the accepted separation.
    let mut prefs = s.diarization_preferences().unwrap().payload;
    prefs.standard.threads = 3;
    s.save_diarization_preferences(1, prefs).unwrap();
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "diarization", "{:?}", flow.error_message);
    assert_eq!(flow.plan, plan);
    let fixed = s
        .load_diarization_input(&flow.diarization_job.as_ref().unwrap().id)
        .unwrap();
    assert_eq!(fixed.parent_id, text);
    assert!(fixed.manual_utterances.is_empty());
    let output = diarize(&s);
    advance(&s);
    // The result waits for the main window to save its open edits.
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    let ready = s.ready_analysis_flows().unwrap();
    assert_eq!(ready.len(), 1);
    publish(&s, &ready[0])
        .unwrap()
        .published_for_test()
        .unwrap();
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "review");
    advance(&s);
    assert_eq!(s.list_jobs(&m).unwrap().len(), 2);
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    assert_eq!(view.id, output);
    assert_eq!(view.utterances[0].effective_text, "点検日です");
    assert_eq!(view.utterances[0].speaker_ids.len(), 1);
    assert_eq!(view.speakers[0].label, "話者1");
    assert!(separated(&s, &m));
}

#[test]
fn missing_models_preserve_recording_and_explicit_generation_explains_settings() {
    let root = tempfile::tempdir().unwrap();
    let (s, m, _) = recorded_fixture(root.path(), 4);
    s.ensure_analysis_flow(&m).unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "configuration");
    assert!(flow.plan.is_none());
    assert!(flow
        .error_message
        .as_deref()
        .unwrap()
        .contains("文字起こしモデルが未導入"));
    assert!(flow
        .error_message
        .as_deref()
        .unwrap()
        .contains("設定のローカルAI"));
    assert!(s.list_jobs(&m).unwrap().is_empty());
    assert_eq!(s.get_meeting(&m).unwrap().unwrap().lifecycle, "recorded");
    assert!(s.recorded_audio_plan(&m).is_ok());
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    let request = mon_storage::storage::analysis_flows::regeneration::Request {
        meeting_id: m.clone(),
        operation_id: Uuid::new_v4().to_string(),
        expected: s.regeneration_admission(&m).unwrap(),
    };
    assert!(analysis_flow::regenerate(&s, &request, &never())
        .unwrap_err()
        .contains("文字起こしモデルが未導入"));
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "configuration");
}

/// Whisper support has ended. A meeting whose settings still name a Whisper model
/// is told that no transcription model is installed, and an old Whisper job
/// asks to be started again; neither one starts an engine.
#[test]
fn a_saved_whisper_model_is_reported_as_not_installed_and_old_jobs_are_not_started() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let saved = s.analysis_preferences().unwrap();
    let mut preferences = saved.payload.clone();
    preferences.standard.backend = None;
    preferences.standard.vad_model_path = None;
    s.save_analysis_preferences(saved.lock_version, preferences)
        .unwrap();
    assert!(analysis_flow::prepare(&s, "standard", &never())
        .unwrap_err()
        .contains("文字起こしモデルが未導入"));
    s.ensure_analysis_flow(&m).unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "configuration");
    assert!(flow
        .error_message
        .as_deref()
        .unwrap()
        .contains("設定のローカルAI"));
    assert!(s.list_jobs(&m).unwrap().is_empty());

    let w = saved.payload.standard;
    let error = transcription::StartRequest {
        meeting_id: m.clone(),
        operation_id: "whisper-job".into(),
        executable_path: w.executable_path.into(),
        model_path: w.model_path.into(),
        vad_model_path: None,
        vad_options: None,
        backend: None,
        threads: 1,
        use_gpu: false,
        profile: "standard".into(),
    }
    .enqueue(&s)
    .unwrap_err();
    assert_eq!(error, mon_models::engine::resident::MISSING_RUNTIME);
    assert!(s.list_jobs(&m).unwrap().is_empty());
}

#[test]
fn transcription_needs_no_speaker_model_and_separation_explains_settings() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let saved = s.diarization_preferences().unwrap();
    s.save_diarization_preferences(saved.lock_version, DiarizationPreferences::default())
        .unwrap();
    let text = transcribe_meeting(&s, &m);
    let before = s.analysis_flow(&m).unwrap().unwrap();
    let error =
        analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap_err();
    assert!(error.contains("話者分離モデルが未導入"), "{error}");
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().id, before.id);
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
}

#[test]
fn utterance_publication_rolls_back_stage_and_revision_when_head_write_fails() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    s.ensure_analysis_flow(&m).unwrap();
    advance(&s);
    let output = transcribe(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    reject_head(&s);
    assert!(s
        .complete_analysis_flow(&flow, || analysis_flow::prepare_followup(&s))
        .is_err());
    let unchanged = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(unchanged.stage, "transcription");
    assert_eq!(unchanged.lock_version, flow.lock_version);
    assert!(s.load_current_analysis(&m).unwrap().is_none());
    assert_eq!(publication_state(&s, &output), "candidate");
    allow_head(&s);
    s.complete_analysis_flow(&flow, || analysis_flow::prepare_followup(&s))
        .unwrap();
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, output);
}

#[test]
fn failed_separation_keeps_the_transcript_and_can_be_run_again() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let text = transcribe_meeting(&s, &m);
    std::fs::write(root.path().join("fail-diarization"), b"fail").unwrap();
    analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap();
    advance(&s);
    let job = s.acquire_local_inference_job().unwrap().unwrap();
    assert!(diarization::process(
        &s,
        &job.id,
        &mon_storage::storage::test_support::never_cancelled,
        &|_| {}
    )
    .is_err());
    s.finish_job(&job.id, 0, "failed", Some("diarization_failed"))
        .unwrap();
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "attention");
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    assert!(!separated(&s, &m));
    std::fs::remove_file(root.path().join("fail-diarization")).unwrap();
    let output = separate_meeting(&s, &m);
    assert_ne!(output, text);
    assert_eq!(s.get_job(&job.id).unwrap().state, "failed");
    assert!(s
        .list_jobs(&m)
        .unwrap()
        .iter()
        .all(|j| j.retry_of_job_id.is_none()));
}

#[test]
fn speaker_model_drift_stops_separation_without_changing_the_transcript() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let text = transcribe_meeting(&s, &m);
    analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap();
    std::fs::write(root.path().join("seg.onnx"), b"different model").unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "attention");
    assert!(flow.diarization_job.is_none());
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    std::fs::write(root.path().join("seg.onnx"), b"segmentation").unwrap();
    separate_meeting(&s, &m);
}

#[test]
fn cancelled_coordinator_does_not_start_and_reopen_keeps_interrupted_job_for_explicit_resume() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    s.ensure_analysis_flow(&m).unwrap();
    analysis_flow::advance(&s, &|| true, &|_| {}).unwrap();
    assert!(s.list_jobs(&m).unwrap().is_empty());
    advance(&s);
    let claimed = s.acquire_local_inference_job().unwrap().unwrap();
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    advance(&s);
    assert_eq!(
        s.analysis_flow(&m)
            .unwrap()
            .unwrap()
            .transcription_job
            .unwrap()
            .state,
        "interrupted"
    );
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
    s.resume_job(&claimed.id).unwrap();
    transcribe(&s);
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
}

#[test]
fn flow_plan_is_immutable_hashed_and_job_scope_is_guarded() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    s.ensure_analysis_flow(&m).unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert!(s
        .update_analysis_flow(
            &flow,
            "pending",
            Some(serde_json::json!({})),
            None,
            None,
            None
        )
        .is_err());
    let other = s.create_meeting("other").unwrap();
    assert!(s.ensure_analysis_flow(&other.id).is_err());
    let mut wrong = flow.transcription_job.clone().unwrap();
    wrong.meeting_id = other.id;
    assert!(s
        .update_analysis_flow(
            &flow,
            "transcription",
            flow.plan.clone(),
            Some(&wrong),
            None,
            None
        )
        .is_err());
    assert!(redirect_diarization(&s).is_err());
    damage_flow_plan(&s);
    assert!(s.analysis_flow(&m).is_err());
    assert!(analysis_flow::advance(
        &s,
        &mon_storage::storage::test_support::never_cancelled,
        &|_| {}
    )
    .is_err());
}

#[test]
fn automatic_publication_protects_existing_current_and_saved_edits() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let w = s.analysis_preferences().unwrap().payload.standard;
    let baseline = transcription::StartRequest {
        meeting_id: m.clone(),
        operation_id: "baseline".into(),
        executable_path: w.executable_path.into(),
        model_path: w.model_path.into(),
        vad_model_path: w.vad_model_path.map(Into::into),
        vad_options: None,
        backend: w.backend,
        threads: 1,
        use_gpu: false,
        profile: "standard".into(),
    }
    .enqueue(&s)
    .unwrap();
    let prior = transcribe(&s);
    assert_eq!(s.get_job(&baseline.id).unwrap().state, "succeeded");
    s.commit_analysis_candidate(&m, &prior, 0, false).unwrap();
    let original = s.load_current_analysis(&m).unwrap().unwrap();
    let draft = s.create_transcript_draft(&m, &prior).unwrap();
    let mut p = draft.payload.clone();
    p.utterances.push(UtteranceEdit {
        utterance_id: original.utterances[0].id.clone(),
        effective_text: "大切な手動修正".into(),
        speaker_ids: vec![],
    });
    let saved = s.save_transcript_draft(&draft.id, 0, p).unwrap();
    s.ensure_analysis_flow(&m).unwrap();
    advance(&s);
    let candidate = transcribe(&s);
    advance(&s);
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap(), original);
    assert_eq!(s.load_transcript_draft(&m).unwrap().unwrap(), saved);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "attention");
    assert!(s.load_visible_analysis(&m, &candidate).unwrap().is_some());
    assert_eq!(s.load_transcript_draft(&m).unwrap().unwrap(), saved);
}

#[test]
fn job_attach_failure_retains_durable_job_and_recovery_does_not_enqueue_a_duplicate() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    s.ensure_analysis_flow(&m).unwrap();
    reject_attach(&s);
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "attention");
    assert!(flow.transcription_job.is_none());
    let jobs = s.list_jobs(&m).unwrap();
    assert_eq!(jobs.len(), 1);
    allow_attach(&s);
    s.update_analysis_flow(&flow, "transcription", flow.plan.clone(), None, None, None)
        .unwrap();
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    advance(&s);
    assert_eq!(
        s.analysis_flow(&m)
            .unwrap()
            .unwrap()
            .transcription_job
            .unwrap()
            .id,
        jobs[0].id
    );
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
}

#[test]
fn unrelated_candidate_cannot_be_a_fixed_input_without_a_flow_and_original_checks_remain() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let w = s.analysis_preferences().unwrap().payload.standard;
    let job = transcription::StartRequest {
        meeting_id: m.clone(),
        operation_id: "standalone".into(),
        executable_path: w.executable_path.into(),
        model_path: w.model_path.into(),
        vad_model_path: w.vad_model_path.map(Into::into),
        vad_options: None,
        backend: w.backend,
        threads: 1,
        use_gpu: false,
        profile: "standard".into(),
    }
    .enqueue(&s)
    .unwrap();
    let id = transcribe(&s);
    let source = s.load_visible_analysis(&m, &id).unwrap().unwrap();
    let request = MinutesJobRequest {
        meeting_id: m.clone(),
        operation_id: "unrelated".into(),
        expected_analysis_id: id,
        expected_content_hash: source.content_hash,
        expected_meeting_lock_version: 0,
        expected_draft: None,
    };
    assert!(s
        .enqueue_diarization_source_version(
            request,
            serde_json::json!({}),
            Some(&job.id),
            mon_storage::current_formats::DIARIZATION,
            |_| Ok((serde_json::json!({}), 1))
        )
        .is_err());
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
    assert!(s.load_current_analysis(&m).unwrap().is_none());
}

#[test]
fn saved_speaker_counts_are_ignored_and_only_the_requested_count_reaches_diarization() {
    let root = tempfile::tempdir().unwrap();
    let (s, _) = fixture(root.path());
    let before = s.diarization_preferences().unwrap();
    // 以前の版が取り込み時に保存した人数は、自動の処理に使わない。
    let options = mon_media::import::ImportOptions {
        num_speakers: Some(5),
    };
    let (import, _, _) = pending_configured_import(&s, "initial-count", &options);
    s.finalize_audio_import(&import.id).unwrap();
    let m = import.meeting_id;
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert!(flow.plan.unwrap().get("speakerCounts").is_none());
    transcribe(&s);
    advance(&s);
    assert!(s
        .analysis_flow(&m)
        .unwrap()
        .unwrap()
        .diarization_job
        .is_none());
    for invalid in [0, 51, u32::MAX] {
        assert!(
            analysis_flow::separate(&s, &separation_request(&s, &m, Some(invalid)), &never())
                .is_err()
        );
    }
    let mut request = separation_request(&s, &m, Some(4));
    let accepted = analysis_flow::separate(&s, &request, &never()).unwrap();
    assert_eq!(
        s.separation_replay(&request).unwrap().unwrap().id,
        accepted.id
    );
    request.num_speakers = Some(3);
    assert!(s.separation_replay(&request).is_err());
    advance(&s);
    let job = s
        .analysis_flow(&m)
        .unwrap()
        .unwrap()
        .diarization_job
        .unwrap();
    assert_eq!(
        s.fixed_job_input(&job.id).unwrap().0.parameters["diarization"]["tracks"][0]["numSpeakers"],
        4
    );
    diarize(&s);
    advance(&s);
    publish(&s, &s.ready_analysis_flows().unwrap()[0]).unwrap();
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
    assert_eq!(s.diarization_preferences().unwrap().payload, before.payload);
}

/// 会議を開くときに読むもの。
fn open_meeting(s: &Storage, meeting: &str) {
    s.load_current_analysis_presentation(meeting)
        .unwrap()
        .unwrap();
    s.load_transcript_draft(meeting).unwrap();
    s.voice_context(meeting).unwrap();
}

// 解析版の内容全体のハッシュは、版を作るときと確定するときにだけ計算する。
#[test]
fn transcript_content_is_hashed_only_when_a_revision_is_created_or_published() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let before = content_hashes();
    let output = transcribe_meeting(&s, &m);
    // 候補の作成と、候補の公開の2回。
    assert_eq!(content_hashes() - before, 2);
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, output);

    // 会議を開くとき、「再生成」「話者分離」の確認画面の前は計算しない。
    let before = content_hashes();
    open_meeting(&s, &m);
    s.regeneration_admission(&m).unwrap();
    assert!(!s.speakers_separated(&m).unwrap());
    assert_eq!(content_hashes() - before, 0);
}
