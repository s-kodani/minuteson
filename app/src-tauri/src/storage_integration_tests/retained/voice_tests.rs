use super::*;
pub(in crate::storage) fn fixture() -> (tempfile::TempDir, Storage, String, String) {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (m, _, _) = super::super::playback::tests::fixture(&s);
    let manifest_hash = s.canonical_audio_plan(&m).unwrap().manifest_hash;
    let input = AnalysisInput {
        audio_manifest_hash: manifest_hash,
        profile_snapshot: serde_json::json!({}),
        config: serde_json::json!({}),
        speakers: vec![SpeakerInput {
            key: "voice-a".into(),
            label: "話者A".into(),
        }],
        segments: vec![SpeakerSegmentInput {
            track_id: "track".into(),
            speaker_key: Some("voice-a".into()),
            start_us: 0,
            end_us: 1_000_000,
            overlap_group: None,
            confidence: None,
        }],
        utterances: vec![UtteranceInput {
            track_id: "track".into(),
            start_us: 0,
            end_us: 1_000_000,
            text: "登録用の発言".into(),
            speaker_keys: vec!["voice-a".into()],
            confidence: None,
        }],
    };
    let id = s.create_analysis_candidate(&m, input).unwrap();
    s.commit_analysis_candidate(
        &m,
        &id,
        s.get_meeting(&m).unwrap().unwrap().lock_version,
        false,
    )
    .unwrap();
    let speaker = s.load_current_analysis(&m).unwrap().unwrap().speakers[0]
        .id
        .clone();
    (root, s, m, speaker)
}
pub(super) fn enqueue(
    s: &Storage,
    m: &str,
    speaker: &str,
    registration: bool,
) -> (JobSnapshot, JobSpec, Plan) {
    enqueue_selected(s, m, speaker, registration, None)
}
pub(super) fn enqueue_selected(
    s: &Storage,
    m: &str,
    speaker: &str,
    registration: bool,
    selected: Option<Vec<Window>>,
) -> (JobSnapshot, JobSpec, Plan) {
    enqueue_with_model(s, m, speaker, registration, selected, &"a".repeat(64), None)
}
fn enqueue_with_model(
    s: &Storage,
    m: &str,
    speaker: &str,
    registration: bool,
    selected: Option<Vec<Window>>,
    model_hash: &str,
    person_id: Option<String>,
) -> (JobSnapshot, JobSpec, Plan) {
    let c = s.voice_context(m).unwrap();
    let fp = mon_native::file_verification::Fingerprint {
        path: PathBuf::from(crate::storage::test_support::absolute("/test-only")),
        size: 1,
        sha256: "a".repeat(64),
    };
    let engine = mon_models::engine::sherpa::SherpaConfig {
        executable: fp.clone(),
        segmentation_model: fp.clone(),
        embedding_model: mon_native::file_verification::Fingerprint {
            sha256: model_hash.into(),
            ..fp.clone()
        },
        runtime_libraries: vec![fp.clone()],
        threads: 1,
        cluster_threshold_milli: 500,
        window_shift_milli: 100,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
    };
    let plan = Plan {
        resident_runtime: crate::local_engine::resident::prepare(s.root(), "sherpa").unwrap(),
        matching_options: (!registration).then(Default::default),
        matching_policy: (!registration).then(voice::MatchingPolicy::fixed),
        schema_version: crate::current_formats::VOICE,
        engine,
        extractor: crate::diarization::embedding::ExtractorConfig {
            library_index: 0,
            helper: fp.clone(),
            library: fp,
        },
        book_hash: c.book_hash,
        working_hash: c.working_hash,
        audio_manifest_hash: s.recorded_analysis_input(m).unwrap().0.manifest_hash,
        person_name: (registration && person_id.is_none()).then(|| "田中".into()),
        person_id,
        windows: selected.clone().unwrap_or_else(|| {
            c.windows
                .into_iter()
                .filter(|w| w.speaker_id == speaker)
                .collect()
        }),
    };
    let view = s.load_current_analysis(m).unwrap().unwrap();
    let operation_id = Uuid::new_v4().to_string();
    let request = Start {
        meeting_id: m.into(),
        operation_id: operation_id.clone(),
        analysis_id: view.id.clone(),
        working_hash: plan.working_hash.clone(),
        book_hash: plan.book_hash.clone(),
        speaker_id: registration.then(|| speaker.into()),
        person_id: plan.person_id.clone(),
        person_name: plan.person_name.clone(),
        selected_windows: selected,
    };
    let spec = JobSpec {
        meeting_id: m.into(),
        operation_id,
        kind: if registration {
            JobKind::VoiceRegistration
        } else {
            JobKind::VoiceMatching
        },
        input_analysis_id: Some(view.id),
        input_hash: view.content_hash,
        profile_snapshot: serde_json::json!({"profile":"test"}),
        parameters: serde_json::json!({"voice":plan,"voiceRequest":request}),
        total_units: Some(1),
    };
    let job = s.enqueue_job(spec.clone()).unwrap();
    assert_eq!(s.acquire_local_inference_job().unwrap().unwrap().id, job.id);
    (job, spec, plan)
}
pub(in crate::storage) fn register(s: &Storage, m: &str, speaker: &str) -> String {
    let (job, spec, plan) = enqueue(s, m, speaker, true);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    s.fixed_job_input(&job.id).unwrap();
    s.voice_people().unwrap()[0].id.clone()
}
pub(in crate::storage) fn seed_person(s: &Storage, m: &str) -> String {
    let person = Uuid::new_v4().to_string();
    let sample = Uuid::new_v4().to_string();
    let db = s.connection.lock().unwrap();
    db.execute("INSERT INTO voice_people VALUES(?1,'田中',1,0)", [&person])
        .unwrap();
    db.execute(
        "INSERT INTO voice_samples VALUES(?1,?2,?3,?4,2,?5,?6,NULL,'track',0,1000000,0)",
        params![
            sample,
            person,
            "a".repeat(64),
            voice::EXTRACTOR,
            voice::encode(&[1., 0.]).unwrap(),
            m
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO voice_sample_audio(id,state) VALUES(?1,'unavailable')",
        [&sample],
    )
    .unwrap();
    person
}
#[test]
fn user_matching_plan_is_frozen_and_deduplication_tracks_model_registry_and_preferences() {
    let (_root, s, m, speaker) = fixture();
    let (_, mut spec, mut plan) = enqueue(&s, &m, &speaker, false);
    plan.schema_version = crate::current_formats::VOICE;
    plan.matching_options =
        Some(super::super::voice_preferences::VoiceMatchingPreferences::default());
    plan.matching_policy = Some(voice::MatchingPolicy::fixed());
    spec.operation_id = Uuid::new_v4().to_string();
    spec.parameters["voice"] = serde_json::to_value(&plan).unwrap();
    s.enqueue_job(spec.clone()).unwrap();
    let model = &plan.engine.embedding_model.sha256;
    assert!(s
        .has_voice_matching(&plan_source(&spec), &plan.book_hash, model)
        .unwrap());
    assert!(!s
        .has_voice_matching(&plan_source(&spec), &"f".repeat(64), model)
        .unwrap());
    assert!(!s
        .has_voice_matching(&plan_source(&spec), &plan.book_hash, &"e".repeat(64))
        .unwrap());
    s.save_voice_matching_preferences(
        0,
        super::super::voice_preferences::VoiceMatchingPreferences {
            similarity_threshold_milli: 700,
            margin_threshold_milli: 50,
        },
    )
    .unwrap();
    assert!(!s
        .has_voice_matching(&plan_source(&spec), &plan.book_hash, model)
        .unwrap());
    let mut db = s.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    check_plan(&tx, &spec, &plan).unwrap(); // the old frozen thresholds still apply
    let mut invalid = plan.clone();
    invalid.matching_policy = None;
    let mut changed = spec.clone();
    changed.parameters["voice"] = serde_json::to_value(&invalid).unwrap();
    assert!(check_plan(&tx, &changed, &invalid).is_err());
    invalid = plan.clone();
    invalid.schema_version = 1;
    changed.parameters["voice"] = serde_json::to_value(&invalid).unwrap();
    assert!(check_plan(&tx, &changed, &invalid).is_err());
}
fn plan_source(spec: &JobSpec) -> String {
    spec.input_analysis_id.clone().unwrap()
}

#[test]
fn user_thresholds_override_evaluated_policy_and_candidate_floor_but_require_clean_audio() {
    for (score, duration, threshold, expected) in [
        (0.9, 3_000_000, 800, "automatic"),
        (0.4, 3_000_000, 300, "automatic"),
        (0.9, 2_999_999, 800, "candidate"),
    ] {
        let (_root, s, m, speaker) = fixture();
        seed_person(&s, &m);
        let (_job, spec, mut plan) = enqueue(&s, &m, &speaker, false);
        plan.schema_version = crate::current_formats::VOICE;
        plan.matching_policy = Some(voice::MatchingPolicy::fixed());
        plan.matching_options = Some(super::super::voice_preferences::VoiceMatchingPreferences {
            similarity_threshold_milli: threshold,
            margin_threshold_milli: 100,
        });
        let mut window = plan.windows[0].clone();
        window.end_us = duration;
        let mut db = s.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO voice_policies VALUES('strict',?1,?2,0.99,0.99,?3,0)",
            params!["a".repeat(64), voice::EXTRACTOR, "b".repeat(64)],
        )
        .unwrap();
        publish_matches(
            &tx,
            &spec,
            &plan,
            vec![(window, vec![score, (1_f32 - score * score).sqrt()])],
        )
        .unwrap();
        let found = matches(&tx, spec.input_analysis_id.as_deref().unwrap()).unwrap();
        assert_eq!(found[0].state, expected);
        let policy: String = tx
            .query_row("SELECT policy_version FROM voice_matches", [], |r| r.get(0))
            .unwrap();
        assert!(policy.starts_with("user_thresholds_v1:"));
        if expected == "automatic" {
            assert_eq!(
                drafts::load_draft(&tx, &m)
                    .unwrap()
                    .unwrap()
                    .payload
                    .speaker_names[0]
                    .display_name
                    .as_deref(),
                Some("田中")
            );
        }
    }
}

#[test]
fn voice_sample_playback_rechecks_registration_after_preparing_audio() {
    let (_root, s, m, speaker) = fixture();
    register(&s, &m, &speaker);
    let sample = s.voice_people().unwrap()[0].samples[0].id.clone();
    let checks = std::cell::Cell::new(0);
    let error = s
        .prepare_voice_sample_audio_cancellable(&sample, &|| {
            checks.set(checks.get() + 1);
            if checks.get() == 2 {
                s.connection
                    .lock()
                    .unwrap()
                    .execute("DELETE FROM voice_samples WHERE id=?1", [&sample])
                    .unwrap();
            }
            false
        })
        .err()
        .unwrap();
    assert!(error.contains("登録した声"), "{error}");
}

#[test]
fn registration_and_completion_are_atomic_and_reject_empty_and_cancelled_results() {
    let (_root, s, m, speaker) = fixture();
    let (job, spec, plan) = enqueue(&s, &m, &speaker, true);
    assert!(s
        .publish_voice_result(&spec, &plan, vec![], &job.id)
        .is_err());
    assert!(s.voice_people().unwrap().is_empty());
    assert_eq!(s.get_job(&job.id).unwrap().state, "running");
    s.request_job_pause(&job.id, "user").unwrap();
    s.save_job_checkpoint(&job.id, 0, 0, serde_json::json!({"voiceResult":false}))
        .unwrap();
    s.finish_job(&job.id, 0, "cancelled", None).unwrap();
    assert!(s
        .publish_voice_result(
            &spec,
            &plan,
            vec![(plan.windows[0].clone(), vec![1., 0.])],
            &job.id
        )
        .is_err());
    assert!(s.voice_people().unwrap().is_empty());
    register(&s, &m, &speaker);
    assert_eq!(s.voice_people().unwrap()[0].samples.len(), 1);
    assert_eq!(s.voice_context(&m).unwrap().matches[0].state, "confirmed");
    assert_eq!(
        s.load_transcript_draft(&m)
            .unwrap()
            .unwrap()
            .payload
            .speaker_names[0]
            .display_name
            .as_deref(),
        Some("田中")
    );
}
#[test]
fn uncalibrated_match_is_a_candidate_and_manual_confirmation_uses_draft_history() {
    let (_root, s, m, speaker) = fixture();
    let person = seed_person(&s, &m);
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    let context = s.voice_context(&m).unwrap();
    assert_eq!(context.matches[0].state, "candidate");
    assert!(s.load_transcript_draft(&m).unwrap().is_none());
    s.decide_voice_match(
        &m,
        &context.analysis_id,
        &speaker,
        Some(person.clone()),
        &context.working_hash,
    )
    .unwrap();
    let draft = s.load_transcript_draft(&m).unwrap().unwrap();
    assert_eq!(
        draft.payload.speaker_names[0].display_name.as_deref(),
        Some("田中")
    );
    assert_eq!(draft.lock_version, 1);
    assert!(s
        .decide_voice_match(
            &m,
            &context.analysis_id,
            &speaker,
            None,
            &context.working_hash
        )
        .is_err());
    let context = s.voice_context(&m).unwrap();
    s.decide_voice_match(
        &m,
        &context.analysis_id,
        &speaker,
        None,
        &context.working_hash,
    )
    .unwrap();
    assert!(s
        .load_transcript_draft(&m)
        .unwrap()
        .unwrap()
        .payload
        .speaker_names[0]
        .display_name
        .is_none());
    assert_eq!(
        s.voice_people().unwrap()[0].samples.len(),
        1,
        "confirmation must never train the registry"
    );
}
#[test]
fn model_mismatch_unknown_voice_and_registry_changes_cannot_silently_apply_names() {
    let (_root, s, m, speaker) = fixture();
    let person = seed_person(&s, &m);
    s.connection
        .lock()
        .unwrap()
        .execute("UPDATE voice_samples SET model_hash=?1", ["b".repeat(64)])
        .unwrap();
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    assert!(s.voice_context(&m).unwrap().matches.is_empty());
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    let p = s.voice_people().unwrap().remove(0);
    s.manage_voice_person(&person, p.version, Some("変更後".into()), None)
        .unwrap();
    assert!(s
        .publish_voice_result(
            &spec,
            &plan,
            vec![(plan.windows[0].clone(), vec![1., 0.])],
            &job.id
        )
        .is_err());
    assert!(s.voice_context(&m).unwrap().matches.is_empty());
}
#[test]
fn eres2net_and_titanet_voices_can_be_added_to_one_person_and_match_only_their_model() {
    let (_root, s, m, speaker) = fixture();
    let eres2net = "1a331345f04805badbb495c775a6ddffcdd1a732567d5ec8b3d5749e3c7a5e4b";
    let titanet = "ad4a1802485d8b34c722d2a9d04249662f2ece5d28a7a039063ca22f515a789e";
    let mut original = vec![0.; 512];
    original[0] = 1.;
    let mut additional = vec![0.; 192];
    additional[191] = 1.;
    let (job, spec, plan) = enqueue_with_model(&s, &m, &speaker, true, None, eres2net, None);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), original.clone())],
        &job.id,
    )
    .unwrap();
    let person = s.voice_people().unwrap().remove(0);
    let original_sample = person.samples[0].id.clone();
    let analysis = s.load_current_analysis(&m).unwrap().unwrap();
    let (job, spec, plan) = enqueue_with_model(
        &s,
        &m,
        &speaker,
        true,
        None,
        titanet,
        Some(person.id.clone()),
    );
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), additional.clone())],
        &job.id,
    )
    .unwrap();
    let people = s.voice_people().unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].name, "田中");
    assert_eq!(people[0].samples.len(), 2);
    assert!(people[0].samples.iter().any(|v| v.id == original_sample
        && v.model_hash == eres2net
        && v.model_name.as_deref() == Some("3D-Speaker ERes2Net base")));
    assert!(people[0].samples.iter().any(
        |v| v.model_hash == titanet && v.model_name.as_deref() == Some("NVIDIA TitaNet small")
    ));
    assert_eq!(
        s.load_current_analysis(&m).unwrap().unwrap().id,
        analysis.id
    );
    let draft = s.load_transcript_draft(&m).unwrap().unwrap();
    for (hash, vector) in [(eres2net, original.clone()), (titanet, additional)] {
        // Confirmed decisions otherwise intentionally suppress a new match.
        s.connection
            .lock()
            .unwrap()
            .execute("DELETE FROM voice_matches", [])
            .unwrap();
        let (job, spec, plan) = enqueue_with_model(&s, &m, &speaker, false, None, hash, None);
        s.publish_voice_result(
            &spec,
            &plan,
            vec![(plan.windows[0].clone(), vector)],
            &job.id,
        )
        .unwrap();
        let matches = s.voice_context(&m).unwrap().matches;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].person_id.as_deref(), Some(person.id.as_str()));
        assert_eq!(matches[0].model_hash, hash);
        assert_eq!(
            s.load_transcript_draft(&m).unwrap().unwrap().payload,
            draft.payload
        );
    }
    let db = s.connection.lock().unwrap();
    validate_registry(&db).unwrap();
    let (dimension, bytes): (i64, Vec<u8>) = db
        .query_row(
            "SELECT dimension,vector FROM voice_samples WHERE id=?1",
            [&original_sample],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(dimension, 512);
    assert_eq!(
        voice::decode(&bytes, usize::try_from(dimension).unwrap()).unwrap(),
        original
    );
}
#[test]
fn removing_person_keeps_applied_name_and_removing_source_keeps_registered_features() {
    let (_root, s, m, speaker) = fixture();
    let person = seed_person(&s, &m);
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    let c = s.voice_context(&m).unwrap();
    s.decide_voice_match(
        &m,
        &c.analysis_id,
        &speaker,
        Some(person.clone()),
        &c.working_hash,
    )
    .unwrap();
    {
        let db = s.connection.lock().unwrap();
        db.execute("UPDATE file_assets SET state='missing'", [])
            .unwrap();
    }
    assert_eq!(s.voice_people().unwrap()[0].samples.len(), 1);
    assert!(!s.voice_people().unwrap()[0].samples[0].source_available);
    let p = s.voice_people().unwrap().remove(0);
    assert!(s
        .manage_voice_person(&person, p.version - 1, None, None)
        .is_err());
    s.manage_voice_person(&person, p.version, None, None)
        .unwrap();
    assert!(s.voice_people().unwrap().is_empty());
    assert_eq!(
        s.load_transcript_draft(&m)
            .unwrap()
            .unwrap()
            .payload
            .speaker_names[0]
            .display_name
            .as_deref(),
        Some("田中")
    );
    assert!(s.voice_context(&m).unwrap().matches[0].person_id.is_none());
}
#[test]
fn short_queries_remain_candidates_despite_evaluated_policy() {
    let (_root, s, m, speaker) = fixture();
    seed_person(&s, &m);
    {
        let db = s.connection.lock().unwrap();
        db.execute(
            "INSERT INTO voice_policies VALUES(?1,?2,?3,0.9,0.1,?4,0)",
            params![
                Uuid::new_v4().to_string(),
                "a".repeat(64),
                voice::EXTRACTOR,
                "b".repeat(64)
            ],
        )
        .unwrap();
    }
    let before = s.load_current_analysis(&m).unwrap();
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    assert_eq!(s.voice_context(&m).unwrap().matches[0].state, "candidate");
    assert_eq!(s.load_current_analysis(&m).unwrap(), before);
    assert!(s.load_transcript_draft(&m).unwrap().is_none());
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![-1., 0.])],
        &job.id,
    )
    .unwrap();
    assert!(s.load_transcript_draft(&m).unwrap().is_none());
}
#[test]
fn lost_acceptance_and_completion_replies_reuse_the_original_registration() {
    let (_root, s, m, speaker) = fixture();
    let (job, spec, plan) = enqueue(&s, &m, &speaker, true);
    let request: Start = serde_json::from_value(spec.parameters["voiceRequest"].clone()).unwrap();
    assert_eq!(crate::voice::start(&s, request.clone()).unwrap().id, job.id);
    let mut changed = request.clone();
    changed.person_name = Some("別の名前".into());
    assert!(crate::voice::start(&s, changed).is_err());
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    assert_eq!(crate::voice::start(&s, request).unwrap().state, "succeeded");
    assert_eq!(s.voice_people().unwrap().len(), 1);
    assert_eq!(s.voice_people().unwrap()[0].samples.len(), 1);
}
#[test]
fn calibrated_policy_keeps_ambiguous_and_manually_named_speakers_as_candidates() {
    let (_root, s, m, speaker) = fixture();
    seed_person(&s, &m);
    seed_person(&s, &m);
    {
        let db = s.connection.lock().unwrap();
        db.execute(
            "INSERT INTO voice_policies VALUES(?1,?2,?3,0.9,0.1,?4,0)",
            params![
                Uuid::new_v4().to_string(),
                "a".repeat(64),
                voice::EXTRACTOR,
                "b".repeat(64)
            ],
        )
        .unwrap();
    }
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    assert_eq!(s.voice_context(&m).unwrap().matches[0].state, "candidate");
    assert!(s.load_transcript_draft(&m).unwrap().is_none());
    let mut draft = s
        .create_transcript_draft(&m, &spec.input_analysis_id.clone().unwrap())
        .unwrap();
    draft.payload.speaker_names.push(drafts::SpeakerNameEdit {
        speaker_id: speaker.clone(),
        display_name: Some("手動の名前".into()),
    });
    s.save_transcript_draft(&draft.id, draft.lock_version, draft.payload)
        .unwrap();
    let (job, spec, plan) = enqueue(&s, &m, &speaker, false);
    s.publish_voice_result(
        &spec,
        &plan,
        vec![(plan.windows[0].clone(), vec![1., 0.])],
        &job.id,
    )
    .unwrap();
    assert_eq!(
        s.load_transcript_draft(&m)
            .unwrap()
            .unwrap()
            .payload
            .speaker_names[0]
            .display_name
            .as_deref(),
        Some("手動の名前")
    );
}
