//! 利用者が直接触る書き込みは、バックアップ中と会議の削除中に、SQLite の拒否の文ではなく
//! 止めている理由を返す。止めている間も、応答を失った要求の照合は通す。
use super::minutes_input::MinutesJobRequest;
use super::minutes_markdown::SaveMarkdownRequest;
use super::*;
use serde_json::json;

const BACKUP: &str = "保存領域の切替・保守が進行中です";
const DELETION: &str = "この会議は削除の確認・処理中です";

fn error<T>(result: Result<T, String>) -> Option<String> {
    result.err()
}

#[test]
fn user_writes_explain_why_they_are_refused_and_lost_replies_are_still_found() {
    let (_root, s, request) = transcript_consolidation::tests::fixture();
    let meeting = request.meeting_id.clone();
    let analysis = request.analysis_id.clone();
    let saved_request = SaveMarkdownRequest {
        meeting_id: meeting.clone(),
        operation_id: Uuid::new_v4().to_string(),
        expected: None,
        markdown: "# 点検会議\n".into(),
    };
    let saved = s.save_minutes_markdown(saved_request.clone()).unwrap();
    let job = |operation: &str| {
        s.enqueue_job(JobSpec {
            meeting_id: meeting.clone(),
            kind: JobKind::Transcription,
            operation_id: operation.into(),
            input_analysis_id: None,
            input_hash: s.recorded_audio_plan(&meeting).unwrap().manifest_hash,
            profile_snapshot: json!({"engine": "test", "model_hash": "b".repeat(64)}),
            parameters: json!({"schemaVersion":4,"window_seconds": 30}),
            total_units: Some(10),
        })
        .unwrap()
    };
    let paused = job("paused");
    let paused = s.request_job_pause(&paused.id, "user").unwrap();
    let cancelled = job("cancelled");
    let cancelled = s.finish_job(&cancelled.id, 0, "cancelled", None).unwrap();
    let retry = |operation: &str| {
        let (spec, checkpoint) = s.fixed_job_input(&cancelled.id).unwrap();
        s.enqueue_retry_job(&cancelled, &spec, checkpoint.as_ref(), operation)
    };
    let retried = retry("retry").unwrap();
    s.finish_job(&retried.id, 0, "cancelled", None).unwrap();
    let hash = s.preview_minutes_optimization_input(&meeting).unwrap();
    let lock = s.get_meeting(&meeting).unwrap().unwrap().lock_version;

    let refused_for_the_meeting = |reason: &str| {
        let results = [
            (
                "save minutes",
                error(s.save_minutes_markdown(SaveMarkdownRequest {
                    operation_id: Uuid::new_v4().to_string(),
                    expected: Some(saved.stamp()),
                    markdown: "# 変更後\n".into(),
                    ..saved_request.clone()
                })),
            ),
            (
                "generate minutes",
                error(s.enqueue_minutes_job(
                    MinutesJobRequest {
                        meeting_id: meeting.clone(),
                        operation_id: Uuid::new_v4().to_string(),
                        expected_meeting_lock_version: lock,
                        expected_analysis_id: analysis.clone(),
                        expected_content_hash: request.expected_content_hash.clone(),
                        expected_draft: None,
                    },
                    json!({}),
                    json!({}),
                    None,
                )),
            ),
            (
                "start voice",
                error(s.start_voice(
                    voice::Start {
                        meeting_id: meeting.clone(),
                        operation_id: Uuid::new_v4().to_string(),
                        analysis_id: analysis.clone(),
                        working_hash: hash.working_content_hash.clone(),
                        book_hash: String::new(),
                        speaker_id: None,
                        person_id: None,
                        person_name: None,
                        selected_windows: None,
                    },
                    || panic!("止めている間にモデルを調べた"),
                )),
            ),
            (
                "decide voice",
                error(s.decide_voice_match(
                    &meeting,
                    &analysis,
                    "speaker",
                    None,
                    &hash.working_content_hash,
                )),
            ),
            ("pause", error(s.request_job_pause(&paused.id, "user"))),
            ("resume", error(s.resume_job(&paused.id))),
            (
                "cancel",
                error(s.finish_job(&paused.id, 0, "cancelled", None)),
            ),
            ("retry", error(retry("another"))),
        ];
        for (write, error) in results {
            assert_eq!(error.as_deref(), Some(reason), "{write}");
        }
        // 受け付け済みの要求は、止めている間も結果を返す。
        assert_eq!(
            s.save_minutes_markdown(saved_request.clone()).unwrap(),
            saved
        );
        assert_eq!(retry("retry").unwrap().id, retried.id);
    };

    assert!(s.model_download_guidance().unwrap().pending);
    let completion = s.speaker_completion_preferences().unwrap();
    let mut completion_payload = completion.payload;
    completion_payload.similarity_threshold_milli -= 10;
    let voices = s.voice_matching_preferences().unwrap();
    let mut voices_payload = voices.payload;
    voices_payload.similarity_threshold_milli -= 10;
    // 会議と無関係な設定は、会議の削除中は保存できる。バックアップ中だけ断る。
    let settings = || {
        [
            (
                "completion",
                error(s.save_speaker_completion_preferences(
                    completion.lock_version,
                    completion_payload,
                )),
            ),
            (
                "voices",
                error(s.save_voice_matching_preferences(voices.lock_version, voices_payload)),
            ),
            ("guidance", error(s.dismiss_model_download_guidance())),
        ]
    };

    let backup = s
        .prepare_backup_snapshot(&test_support::never_cancelled)
        .unwrap();
    refused_for_the_meeting(BACKUP);
    for (write, error) in settings() {
        assert_eq!(error.as_deref(), Some(BACKUP), "{write}");
    }
    drop(backup);

    s.reserve_meeting_deletion(&meeting).unwrap();
    refused_for_the_meeting(DELETION);
    for (write, error) in settings() {
        assert_eq!(error, None, "{write}");
    }
    s.release_meeting_deletion(&meeting).unwrap();

    // 止めている間に何も書かれていないので、同じ操作がそのまま通る。
    assert_eq!(s.resume_job(&paused.id).unwrap().state, "queued");
}
