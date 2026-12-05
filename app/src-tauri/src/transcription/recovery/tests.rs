use serde_json::json;
use std::{fs, path::PathBuf};

#[test]
#[ignore = "writes ONLY an explicitly authorized MON_RECOVERY_MEETING_ID in MON_RECOVERY_LIVE_ROOT; app must be closed"]
fn private_authorized_meeting_regeneration_commits_the_completed_transcript() {
    #[cfg(windows)]
    let _installed = crate::local_engine::resident::InstalledAdmission::enter();
    let root = PathBuf::from(
        std::env::var_os("MON_RECOVERY_LIVE_ROOT").expect("explicit live root required"),
    )
    .canonicalize()
    .unwrap();
    let meeting = std::env::var("MON_RECOVERY_MEETING_ID").expect("explicit meeting required");
    let report =
        PathBuf::from(std::env::var_os("MON_RECOVERY_REPORT").expect("workspace report required"));
    let store =
        crate::storage::Storage::open_with_models(root.clone(), root.join("models")).unwrap();
    assert!(
        store.load_current_analysis(&meeting).unwrap().is_none(),
        "existing published work requires the normal edit barrier"
    );
    let active = store
        .notification_jobs(&[])
        .unwrap()
        .iter()
        .filter(|n| matches!(n.job.state.as_str(), "queued" | "running" | "pausing"))
        .count();
    assert_eq!(
        active, 0,
        "another job is waiting; do not claim unrelated work"
    );
    let _owner = store.begin_meeting_work(&meeting, "job", None).unwrap();
    let request = crate::storage::analysis_flows::regeneration::Request {
        meeting_id: meeting.clone(),
        operation_id: uuid::Uuid::new_v4().to_string(),
        expected: store.regeneration_admission(&meeting).unwrap(),
        num_speakers: None,
    };
    crate::analysis_flow::regenerate(&store, &request, &|| false).unwrap();
    for kind in ["transcription", "diarization"] {
        let flow = crate::analysis_flow::advance_selected_for_test(&store, &meeting).unwrap();
        let expected = if kind == "transcription" {
            flow.transcription_job.unwrap()
        } else {
            flow.diarization_job.unwrap()
        };
        let job = store.acquire_local_inference_job().unwrap().unwrap();
        assert_eq!(job.id, expected.id);
        assert_eq!(job.meeting_id, meeting);
        assert_eq!(job.kind, kind);
        let result = if kind == "transcription" {
            super::super::process(&store, &job.id, &|| false, &|j| {
                eprintln!(
                    "authorized meeting ASR: {} {}/{:?}",
                    j.state, j.completed_units, j.total_units
                )
            })
            .map_err(|e| e.to_string())
        } else {
            crate::diarization::process(&store, &job.id, &|| false, &|j| {
                eprintln!("authorized meeting speaker processing: {}", j.state)
            })
        };
        if let Err(error) = result {
            let current = store.get_job(&job.id).unwrap();
            store
                .finish_job(
                    &job.id,
                    current.completed_units,
                    "failed",
                    Some("private_verification_failed"),
                )
                .unwrap();
            let _ = crate::analysis_flow::advance_selected_for_test(&store, &meeting);
            panic!("{kind}: {error}");
        }
        assert_eq!(store.get_job(&job.id).unwrap().state, "succeeded");
    }
    let flow = crate::analysis_flow::advance_selected_for_test(&store, &meeting).unwrap();
    assert_eq!(flow.stage, "review");
    let analysis = store.load_current_analysis(&meeting).unwrap().unwrap();
    assert!(!analysis.utterances.is_empty());
    fs::write(report,serde_json::to_vec_pretty(&json!({"meetingId":meeting,"analysisId":analysis.id,"utteranceCount":analysis.utterances.len(),"reviewRanges":analysis.review_ranges,"completed":true})).unwrap()).unwrap();
    eprintln!(
        "authorized meeting COMPLETE: {} utterances; {} review ranges",
        analysis.utterances.len(),
        analysis.review_ranges.len()
    );
}
