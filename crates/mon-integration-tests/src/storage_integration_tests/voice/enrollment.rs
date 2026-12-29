use super::{enqueue, enqueue_selected, fixture, JobSnapshot, JobSpec, Start, Storage};
use mon_storage::storage::{AnalysisInput, SpeakerInput, SpeakerSegmentInput, UtteranceInput};
use mon_storage::test_support::voice::assign_manual;

fn pause_and_resume(s: &Storage, job: &JobSnapshot, spec: &JobSpec) {
    s.request_job_pause(&job.id, "user").unwrap();
    assert_eq!(
        s.save_job_checkpoint(&job.id, 0, 0, serde_json::json!({"voiceResult":false}))
            .unwrap()
            .state,
        "paused"
    );
    assert_eq!(s.resume_job(&job.id).unwrap().state, "queued");
    assert_eq!(s.acquire_local_inference_job().unwrap().unwrap().id, job.id);
    assert_eq!(s.fixed_job_input(&job.id).unwrap().0, *spec);
}

#[test]
fn selected_manual_window_is_fixed_published_and_rejected_after_a_saved_edit() {
    let (_root, s, m, _) = fixture();
    let manual = assign_manual(&s, &m, false);
    let c = s.voice_context(&m).unwrap();
    let selected = vec![c.registration_candidates[0].window.clone()];
    let (job, spec, plan) = enqueue_selected(&s, &m, &manual, true, Some(selected.clone()));
    assert_eq!(plan.schema_version, mon_storage::current_formats::VOICE);
    assert_eq!(plan.windows, selected);
    s.check_voice_plan(&spec, &plan).unwrap();
    // Even read-back of a lost acceptance reply must retain the exact selection.
    let request: Start = serde_json::from_value(spec.parameters["voiceRequest"].clone()).unwrap();
    assert_eq!(
        mon_processing::voice::start(&s, request.clone())
            .unwrap()
            .id,
        job.id
    );
    let mut changed = request;
    changed.selected_windows = Some(vec![]);
    assert!(mon_processing::voice::start(&s, changed).is_err());
    pause_and_resume(&s, &job, &spec);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(selected[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    let person = &s.voice_people().unwrap()[0];
    assert_eq!(person.samples.len(), 1);
    assert!(s.voice_context(&m).unwrap().matches.is_empty());
    assert!(s
        .load_transcript_draft(&m)
        .unwrap()
        .unwrap()
        .payload
        .speaker_names
        .iter()
        .any(|n| n.speaker_id == manual && n.display_name.as_deref() == Some("田中")));
    assert_eq!(
        (person.samples[0].start_us, person.samples[0].end_us),
        (selected[0].start_us, selected[0].end_us)
    );
    let draft = s.load_transcript_draft(&m).unwrap().unwrap();
    let mut payload = draft.payload;
    payload.utterances[0].speaker_ids.clear();
    s.save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap();
    assert!(s.check_voice_plan(&spec, &plan).is_err());
}

#[test]
fn automatic_registration_uses_current_plan_and_replays_exact_request() {
    let (_root, s, m, speaker) = fixture();
    let (job, spec, plan) = enqueue(&s, &m, &speaker, true);
    assert_eq!(plan.schema_version, mon_storage::current_formats::VOICE);
    assert!(spec.parameters["voiceRequest"]
        .get("selectedWindows")
        .is_none());
    let request: Start = serde_json::from_value(spec.parameters["voiceRequest"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        spec.parameters["voiceRequest"]
    );
    assert_eq!(
        mon_processing::voice::start(&s, request).unwrap().id,
        job.id
    );
    pause_and_resume(&s, &job, &spec);
    s.check_voice_plan(&spec, &plan).unwrap();
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
}

#[test]
fn a_materialized_corrected_speaker_registers_and_keeps_a_confirmed_match() {
    let (_root, s, m, _) = fixture();
    let id = s
        .create_analysis_candidate(
            &m,
            AnalysisInput {
                audio_manifest_hash: s.recorded_analysis_input(&m).unwrap().0.manifest_hash,
                profile_snapshot: serde_json::json!({}),
                config: serde_json::json!({}),
                speakers: vec![
                    SpeakerInput {
                        key: "physical".into(),
                        label: "元の話者".into(),
                    },
                    SpeakerInput {
                        key: "corrected".into(),
                        label: "修正した話者".into(),
                    },
                ],
                segments: vec![SpeakerSegmentInput {
                    track_id: "track".into(),
                    speaker_key: Some("physical".into()),
                    start_us: 0,
                    end_us: 1_000_000,
                    overlap_group: None,
                    confidence: None,
                }],
                utterances: vec![UtteranceInput {
                    track_id: "track".into(),
                    speaker_keys: vec!["corrected".into()],
                    start_us: 0,
                    end_us: 1_000_000,
                    text: "修正済みの発言".into(),
                    confidence: None,
                    char_times: None,
                }],
            },
        )
        .unwrap();
    s.commit_analysis_candidate(
        &m,
        &id,
        s.get_meeting(&m).unwrap().unwrap().lock_version,
        true,
    )
    .unwrap();
    let c = s.voice_context(&m).unwrap();
    assert!(c.windows.is_empty());
    let w = c.registration_candidates[0].window.clone();
    let (job, spec, plan) = enqueue_selected(&s, &m, &w.speaker_id, true, Some(vec![w.clone()]));
    s.check_voice_plan(&spec, &plan).unwrap();
    s.publish_voice_result(&spec, &plan, vec![(w.clone(), vec![1., 0.])], &job.id)
        .unwrap();
    let c = s.voice_context(&m).unwrap();
    assert_eq!(c.matches[0].speaker_id, w.speaker_id);
    assert_eq!(c.matches[0].state, "confirmed");
    assert_eq!(c.people[0].samples.len(), 1);
}
