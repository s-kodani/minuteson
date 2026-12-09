//! 以前の版が保存した、文字起こしと話者分離を続けて行う工程。
use super::*;
use mon_storage::storage::analysis_flows::plan::Plan;
use mon_storage::test_support::database;

/// 以前の版の固定条件（両方のモデル）で、文字起こしを終えた工程を作る。
fn combined_flow(s: &Storage, meeting: &str) -> (AnalysisFlow, String) {
    let first = s.ensure_analysis_flow(meeting).unwrap();
    let whisper = analysis_flow::prepare(s, "standard", &never()).unwrap();
    let sherpa = analysis_flow::prepare_separation(s, "standard", &never()).unwrap();
    let plan = Plan {
        sherpa: sherpa.sherpa,
        sherpa_managed: sherpa.sherpa_managed,
        ..whisper
    };
    // 以前の版は、固定条件を作る前に会議音声をそろえる。
    s.ensure_meeting_mix(meeting, &never(), &|_, _| {}).unwrap();
    s.update_analysis_flow(
        &first,
        "transcription",
        Some(serde_json::to_value(plan).unwrap()),
        None,
        None,
        None,
    )
    .unwrap();
    advance(s);
    let text = transcribe(s);
    (s.analysis_flow(meeting).unwrap().unwrap(), text)
}

#[test]
fn unfinished_combined_flow_publishes_the_transcript_without_diarization() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let (_, text) = combined_flow(&s, &m);
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    assert!(!separated(&s, &m));
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
}

#[test]
fn pending_handoff_publishes_the_transcript() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let (flow, text) = combined_flow(&s, &m);
    let job = s
        .flow_job_by_operation(&format!("flow:{}:transcription", flow.id))
        .unwrap()
        .unwrap();
    s.update_analysis_flow(
        &flow,
        "diarization",
        flow.plan.clone(),
        Some(&job),
        None,
        None,
    )
    .unwrap();
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
}

/// 以前の版が話者分離を登録して実行中の工程。
fn running_diarization(s: &Storage, meeting: &str) -> (String, String) {
    let (flow, text) = combined_flow(s, meeting);
    let transcription = flow.transcription_job.clone().unwrap();
    let source = s.load_visible_analysis(meeting, &text).unwrap().unwrap();
    let plan = mon_storage::storage::analysis_flows::plan::saved_plan(
        flow.plan.clone().unwrap(),
        "standard",
    )
    .unwrap();
    let job = diarization::enqueue_source(
        s,
        MinutesJobRequest {
            meeting_id: meeting.into(),
            operation_id: format!("flow:{}:diarization", flow.id),
            expected_analysis_id: source.id,
            expected_content_hash: source.content_hash,
            expected_meeting_lock_version: s.get_meeting(meeting).unwrap().unwrap().lock_version,
            expected_draft: None,
        },
        plan.sherpa.unwrap(),
        "standard",
        s.recorded_analysis_input(meeting)
            .unwrap()
            .0
            .tracks
            .iter()
            .map(|t| diarization::TrackSettings {
                track_id: t.id.clone(),
                num_speakers: None,
            })
            .collect(),
        Some(&transcription.id),
    )
    .unwrap();
    s.update_analysis_flow(
        &flow,
        "diarization",
        flow.plan.clone(),
        Some(&transcription),
        Some(&job),
        None,
    )
    .unwrap();
    (text, job.id)
}

#[test]
fn running_combined_diarization_still_completes_and_publishes_speakers() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let (_, job) = running_diarization(&s, &m);
    // 以前の版の工程の失敗は、話者分離の登録後は話者分離の失敗として案内する。
    assert!(s.analysis_flow(&m).unwrap().unwrap().speaker_separation);
    let output = diarize(&s);
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "review", "{:?}", flow.error_message);
    assert_eq!(flow.diarization_job.unwrap().id, job);
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, output);
    assert!(separated(&s, &m));
}

#[test]
fn cancelled_combined_diarization_publishes_the_transcript() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let (text, job) = running_diarization(&s, &m);
    s.finish_job(&job, 0, "cancelled", None).unwrap();
    advance(&s);
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "review", "{:?}", flow.error_message);
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    assert!(!separated(&s, &m));
}

/// 以前の版が止めた状態（要確認）へ、固定条件を保ったまま移す。
fn stop(s: &Storage, meeting: &str) {
    let flow = s.analysis_flow(meeting).unwrap().unwrap();
    s.update_analysis_flow(
        &flow,
        "attention",
        flow.plan.clone(),
        flow.transcription_job.as_ref(),
        flow.diarization_job.as_ref(),
        Some("以前の版の案内"),
    )
    .unwrap();
}

#[test]
fn stopped_handoff_publishes_the_transcript_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let (_, text) = combined_flow(&s, &m);
    stop(&s, &m);
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    assert!(s.ready_analysis_flows().unwrap().is_empty());
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(flow.stage, "review", "{:?}", flow.error_message);
    assert!(flow.error_message.is_none());
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
    assert!(!separated(&s, &m));
}

#[test]
fn failed_initial_diarization_of_an_earlier_version_publishes_the_transcript() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let (text, job) = running_diarization(&s, &m);
    s.finish_job(&job, 0, "cancelled", None).unwrap();
    stop(&s, &m);
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
    assert_eq!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
}

#[test]
fn a_stopped_flow_of_a_meeting_under_review_for_deletion_is_not_touched() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    combined_flow(&s, &m);
    stop(&s, &m);
    let before = s.analysis_flow(&m).unwrap().unwrap();
    s.reserve_meeting_deletion(&m).unwrap();
    advance(&s);
    let after = s.analysis_flow(&m).unwrap().unwrap();
    assert_eq!(
        (after.stage, after.lock_version),
        (before.stage, before.lock_version)
    );
    assert!(s.load_current_analysis(&m).unwrap().is_none());
    s.release_meeting_deletion(&m).unwrap();
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
}

#[test]
fn a_stopped_flow_waits_for_an_unfinished_audio_deletion() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    combined_flow(&s, &m);
    stop(&s, &m);
    // 音声の削除の記録は、同意の時点の工程の行を照合する。
    database::seed_unfinished_audio_deletion(&s, &Uuid::new_v4().to_string(), &m);
    let before = s.analysis_flow(&m).unwrap().unwrap();
    advance(&s);
    assert_eq!(
        s.analysis_flow(&m).unwrap().unwrap().lock_version,
        before.lock_version
    );
    database::recover_maintenance(&s);
    advance(&s);
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().stage, "review");
}

#[test]
fn failed_transcription_only_publication_is_not_retried_as_an_earlier_flow() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    s.ensure_analysis_flow(&m).unwrap();
    advance(&s);
    transcribe(&s);
    stop(&s, &m);
    let before = s.analysis_flow(&m).unwrap().unwrap();
    advance(&s);
    assert_eq!(
        s.analysis_flow(&m).unwrap().unwrap().lock_version,
        before.lock_version
    );
    assert!(s.load_current_analysis(&m).unwrap().is_none());
}
