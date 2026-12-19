//! 話者分離の完了通知は、反映後に続く自動の声の照合・話者補完の終わりまで待つ。
use super::separation::assign;
use super::*;
use mon_storage::storage::{JobKind, JobSpec};
use mon_storage::test_support::{post_analysis::*, post_analysis_voice::*};

fn follow_up(s: &Storage, job: &str) -> Option<String> {
    s.notification_output(job).unwrap().follow_up
}

fn completion_spec(s: &Storage, meeting: &str, operation: &str) -> JobSpec {
    let analysis = s.load_current_analysis(meeting).unwrap().unwrap();
    JobSpec {
        meeting_id: meeting.into(),
        input_analysis_id: Some(analysis.id.clone()),
        kind: JobKind::SpeakerCompletion,
        operation_id: operation.into(),
        input_hash: analysis_hash(s, &analysis.id),
        profile_snapshot: serde_json::json!({}),
        parameters: serde_json::json!({"completion":{"schemaVersion":COMPLETION}}),
        total_units: Some(1),
    }
}

#[test]
fn diarization_notification_waits_for_publication_and_for_each_follow_up_phase() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    let job = flow.diarization_job.clone().unwrap();
    // 話者分離を終えても、結果を反映する前は後続処理を待つ。
    assert_eq!(follow_up(&s, &job.id).as_deref(), Some("pending"));
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let intent = intent_for_meeting(&s, &m);
    for (phase, expected) in [
        ("completion_pending", "pending"),
        ("completion_enqueued", "pending"),
        ("matching_pending", "pending"),
        ("matching_enqueued", "pending"),
        ("completed", "completed"),
        ("stale", "failed"),
        ("blocked", "failed"),
    ] {
        update_intent_phase_by_id(&s, &intent.id, phase);
        let proof = s.notification_output(&job.id).unwrap();
        assert_eq!(proof.follow_up.as_deref(), Some(expected), "{phase}");
        assert_eq!(proof.warnings, Vec::<String>::new(), "{phase}");
    }
}

#[test]
fn merged_separation_links_its_published_version_not_the_candidate() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    let job = flow.diarization_job.clone().unwrap();
    // 話者分離の実行中に手で話者を設定すると、結果は候補そのものではなく、現在の版へ統合して公開する。
    assign(&s, &m, Some("佐藤"), None);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let published = s.load_current_analysis(&m).unwrap().unwrap().id;
    assert_ne!(Some(published.as_str()), job.output_analysis_id.as_deref());
    let intent = intent_for_meeting(&s, &m);
    assert_eq!(intent.analysis_id, published);
    update_intent_phase_by_id(&s, &intent.id, "matching_pending");
    assert_eq!(follow_up(&s, &job.id).as_deref(), Some("pending"));
    update_intent_phase_by_id(&s, &intent.id, "completed");
    assert_eq!(follow_up(&s, &job.id).as_deref(), Some("completed"));
}

#[test]
fn an_earlier_run_has_no_follow_up_and_other_kinds_have_none() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let transcription = transcribe_meeting(&s, &m);
    let first = run_separation(&s, &m, None);
    let first_job = first.diarization_job.clone().unwrap();
    publish(&s, &first).unwrap().published_for_test().unwrap();
    let first_intent = intent_for_meeting(&s, &m);
    update_intent_phase_by_id(&s, &first_intent.id, "completion_pending");
    assert_eq!(follow_up(&s, &first_job.id).as_deref(), Some("pending"));
    // 新しい実行へ移ると、前の実行の話者分離は後続を持たない。
    let second = run_separation(&s, &m, None);
    let second_job = second.diarization_job.clone().unwrap();
    assert_ne!(first_job.id, second_job.id);
    assert_eq!(follow_up(&s, &first_job.id).as_deref(), Some("completed"));
    assert_eq!(follow_up(&s, &second_job.id).as_deref(), Some("pending"));
    // 文字起こしには後続の状態がない。
    let jobs = s.notification_jobs(&[]).unwrap();
    let transcription_job = jobs
        .iter()
        .find(|j| j.job.output_analysis_id.as_deref() == Some(transcription.as_str()))
        .unwrap();
    assert!(s
        .notification_output(&transcription_job.job.id)
        .unwrap()
        .follow_up
        .is_none());
}

#[test]
fn follow_up_jobs_point_to_their_diarization_job_only_through_the_intent() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    let diarization = flow.diarization_job.clone().unwrap();
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let initial = intent_for_meeting(&s, &m);
    update_intent_phase_by_id(&s, &initial.id, "completion_pending");
    let intent = read_intent(&s, &initial.id).unwrap();
    // 意図が受け付けた補完のジョブは、元の話者分離のジョブへ結び付く。
    let automatic = completion_spec(&s, &m, &intent.completion_operation_id);
    enqueue_and_ack(&s, &intent, &automatic, true);
    // 意図が受け付けていない同種のジョブは、結び付かない。
    let manual = s
        .enqueue_job(completion_spec(&s, &m, &Uuid::new_v4().to_string()))
        .unwrap();
    let jobs = s.notification_jobs(&[]).unwrap();
    let of = |operation: &str| {
        jobs.iter()
            .find(|j| j.job.operation_id == operation)
            .unwrap()
            .follow_up_of
            .clone()
    };
    assert_eq!(
        of(&intent.completion_operation_id).as_deref(),
        Some(diarization.id.as_str())
    );
    assert_eq!(of(&manual.operation_id), None);
    assert!(jobs
        .iter()
        .find(|j| j.job.id == diarization.id)
        .unwrap()
        .follow_up_of
        .is_none());
    // 新しい実行へ移ると、前の実行の後続処理は話者分離へ結び付けない。実行待ちの補完を終えてから進める。
    while let Some(queued) = s.acquire_local_inference_job().unwrap() {
        assert_eq!(queued.kind, "speaker_completion");
        s.finish_job(&queued.id, 0, "failed", Some("synthetic_failure"))
            .unwrap();
    }
    let second = run_separation(&s, &m, None);
    assert_ne!(second.diarization_job.unwrap().id, diarization.id);
    let watched = jobs
        .iter()
        .filter(|j| j.job.operation_id == intent.completion_operation_id)
        .map(|j| j.job.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(watched.len(), 1);
    let jobs = s.notification_jobs(&watched).unwrap();
    assert_eq!(
        jobs.iter()
            .find(|j| j.job.operation_id == intent.completion_operation_id)
            .unwrap()
            .follow_up_of,
        None
    );
}

/// 話者補完まで終えた話者分離の通知に添える要確認の内容。
fn warnings_after_completion(needs_review: u64) -> Vec<String> {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    let diarization = flow.diarization_job.clone().unwrap();
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let initial = intent_for_meeting(&s, &m);
    update_intent_phase_by_id(&s, &initial.id, "completion_pending");
    let intent = read_intent(&s, &initial.id).unwrap();
    enqueue_and_ack(
        &s,
        &intent,
        &completion_spec(&s, &m, &intent.completion_operation_id),
        true,
    );
    let job = s.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, "speaker_completion");
    // 補完の件数と見送りを記録して、補完を終える。
    s.save_job_checkpoint(
        &job.id,
        0,
        1,
        serde_json::json!({
            "completionResult": true,
            "jobId": job.id,
            "updatedCount": 0,
            "skipped": {"below_threshold": 3},
            "needsReviewCount": needs_review,
        }),
    )
    .unwrap();
    mark_job_succeeded(&s, &job.id);
    update_intent_phase_by_id(&s, &intent.id, "completed");
    let proof = s.notification_output(&diarization.id).unwrap();
    assert_eq!(proof.follow_up.as_deref(), Some("completed"));
    proof.warnings
}

#[test]
fn completed_diarization_adds_the_completion_review_details_only_when_something_needs_review() {
    assert_eq!(warnings_after_completion(0), Vec::<String>::new());
    assert_eq!(
        warnings_after_completion(2),
        [
            "0件を補完、3件を見送りました",
            "うち2件は低信頼のため要確認です",
            "閾値未達：3件"
        ]
    );
}

#[test]
fn failed_follow_up_discards_the_success_and_leaves_the_error_on_the_analysis_flow() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    let diarization = flow.diarization_job.clone().unwrap();
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let initial = intent_for_meeting(&s, &m);
    update_intent_phase_by_id(&s, &initial.id, "completion_pending");
    let intent = read_intent(&s, &initial.id).unwrap();
    enqueue_and_ack(
        &s,
        &intent,
        &completion_spec(&s, &m, &intent.completion_operation_id),
        true,
    );
    assert_eq!(follow_up(&s, &diarization.id).as_deref(), Some("pending"));
    let job = s.acquire_local_inference_job().unwrap().unwrap();
    s.finish_job(&job.id, 0, "failed", Some("synthetic_failure"))
        .unwrap();
    s.drain_post_analysis(&|| false).unwrap();
    // 成功通知は出さず、エラーは解析の工程の通知（話者分離）で伝える。
    assert_eq!(follow_up(&s, &diarization.id).as_deref(), Some("failed"));
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    assert!(flow
        .error_message
        .is_some_and(|message| !message.is_empty()));
    assert!(flow.speaker_separation);
}
