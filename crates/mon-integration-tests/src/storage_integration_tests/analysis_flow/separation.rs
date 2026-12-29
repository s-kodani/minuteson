//! 「話者分離を実行」の反映。手の割り当てと処理中の編集を保護する。
use super::*;
use mon_storage::storage::analysis_flows::regeneration::Request;
use mon_storage::test_support::database;
use mon_storage::test_support::diarization::copy_system_track;
use mon_storage::test_support::speaker_completion::ManualSpeaker;

/// 手で設定した話者を保存する。
pub(super) fn assign(
    s: &Storage,
    meeting: &str,
    speaker: Option<&str>,
    text: Option<&str>,
) -> TranscriptDraft {
    let base = s.load_current_analysis(meeting).unwrap().unwrap();
    let draft = s.create_transcript_draft(meeting, &base.id).unwrap();
    let mut payload = draft.payload.clone();
    payload.schema_version = mon_storage::current_formats::TRANSCRIPT_DRAFT;
    let ids: Vec<String> = match speaker {
        Some(name) => {
            let id = format!("manual:{}", Uuid::new_v4());
            payload.manual_speakers.push(ManualSpeaker {
                id: id.clone(),
                label: name.into(),
            });
            payload.speaker_names.push(SpeakerNameEdit {
                speaker_id: id.clone(),
                display_name: Some(name.into()),
            });
            vec![id]
        }
        None => vec![],
    };
    payload.utterances = vec![UtteranceEdit {
        utterance_id: base.utterances[0].id.clone(),
        effective_text: text
            .unwrap_or(&base.utterances[0].effective_text)
            .to_owned(),
        speaker_ids: ids,
    }];
    s.save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap()
}
fn names(s: &Storage, meeting: &str) -> Vec<String> {
    let view = s.load_current_analysis(meeting).unwrap().unwrap();
    view.utterances[0]
        .speaker_ids
        .iter()
        .map(|id| {
            let speaker = view.speakers.iter().find(|s| &s.id == id).unwrap();
            speaker
                .display_name
                .clone()
                .unwrap_or_else(|| speaker.label.clone())
        })
        .collect()
}

/// 古い文字起こしの中身が残っているときと、消した後の両方で確かめる。
fn with_and_without_old_contents(check: impl Fn(&dyn Fn(&Storage))) {
    check(&|_| {});
    check(&|s| {
        assert!(super::superseded::clean(s) > 0);
    });
}

#[test]
fn manual_speaker_on_an_unseparated_meeting_survives_separation_and_rerun() {
    with_and_without_old_contents(|clean| {
        let root = tempfile::tempdir().unwrap();
        let (s, m) = fixture(root.path());
        transcribe_meeting(&s, &m);
        assign(&s, &m, Some("佐藤"), None);
        // 手で設定しただけの会議は、話者分離を反映していない。
        assert!(!separated(&s, &m));
        separate_meeting(&s, &m);
        clean(&s);
        assert_eq!(names(&s, &m), ["佐藤"]);
        assert!(separated(&s, &m));
        separate_meeting(&s, &m);
        clean(&s);
        assert_eq!(names(&s, &m), ["佐藤"]);
    });
}

#[test]
fn explicit_unknown_stays_unknown_when_separation_runs_again() {
    with_and_without_old_contents(|clean| {
        let root = tempfile::tempdir().unwrap();
        let (s, m) = fixture(root.path());
        transcribe_meeting(&s, &m);
        separate_meeting(&s, &m);
        clean(&s);
        assert_eq!(names(&s, &m), ["話者1"]);
        assign(&s, &m, None, None);
        separate_meeting(&s, &m);
        clean(&s);
        assert!(names(&s, &m).is_empty());
    });
}

#[test]
fn edits_saved_while_separating_are_kept_with_their_speakers() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    assign(&s, &m, Some("田中"), Some("処理中の修正"));
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    assert_eq!(view.utterances[0].effective_text, "処理中の修正");
    assert_eq!(names(&s, &m), ["田中"]);
    assert!(s.load_transcript_draft(&m).unwrap().is_none());
    assert!(separated(&s, &m));
}

#[test]
fn text_edits_saved_while_separating_receive_the_detected_speakers() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    let base = s.load_current_analysis(&m).unwrap().unwrap();
    let draft = s.create_transcript_draft(&m, &base.id).unwrap();
    let mut payload = draft.payload.clone();
    payload.utterances = vec![UtteranceEdit {
        utterance_id: base.utterances[0].id.clone(),
        effective_text: "本文だけを直した".into(),
        speaker_ids: vec![],
    }];
    s.save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap();
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    let view = s.load_current_analysis(&m).unwrap().unwrap();
    assert_eq!(view.utterances[0].effective_text, "本文だけを直した");
    assert_eq!(names(&s, &m), ["話者1"]);
}

#[test]
fn regeneration_reassigns_saved_speakers_without_running_diarization() {
    with_and_without_old_contents(|clean| {
        let root = tempfile::tempdir().unwrap();
        let (s, m) = fixture(root.path());
        transcribe_meeting(&s, &m);
        separate_meeting(&s, &m);
        clean(&s);
        let before = s.load_current_analysis(&m).unwrap().unwrap();
        let draft = s.create_transcript_draft(&m, &before.id).unwrap();
        let mut payload = draft.payload.clone();
        payload.speaker_names.push(SpeakerNameEdit {
            speaker_id: before.speakers[0].id.clone(),
            display_name: Some("鈴木".into()),
        });
        s.save_transcript_draft(&draft.id, draft.lock_version, payload)
            .unwrap();
        let request = Request {
            meeting_id: m.clone(),
            operation_id: Uuid::new_v4().to_string(),
            expected: s.regeneration_admission(&m).unwrap(),
        };
        analysis_flow::regenerate(&s, &request, &never()).unwrap();
        advance(&s);
        transcribe(&s);
        advance(&s);
        publish(&s, &s.ready_analysis_flows().unwrap()[0])
            .unwrap()
            .published_for_test()
            .unwrap();
        let view = s.load_current_analysis(&m).unwrap().unwrap();
        assert_ne!(view.id, before.id);
        assert_eq!(names(&s, &m), ["鈴木"]);
        assert!(separated(&s, &m));
        assert_eq!(
            s.list_jobs(&m)
                .unwrap()
                .iter()
                .filter(|j| j.kind == "diarization")
                .count(),
            1
        );
    });
}

/// 発言の本文と、その話者のラベルか名前。
fn lines(s: &Storage, meeting: &str) -> Vec<(String, Vec<String>)> {
    let view = s.load_current_analysis(meeting).unwrap().unwrap();
    view.utterances
        .iter()
        .map(|u| {
            let speakers = u.speaker_ids.iter().map(|id| {
                let speaker = view.speakers.iter().find(|s| &s.id == id).unwrap();
                speaker
                    .display_name
                    .clone()
                    .unwrap_or_else(|| speaker.label.clone())
            });
            (u.effective_text.clone(), speakers.collect())
        })
        .collect()
}
fn line(text: &str, speakers: &[&str]) -> (String, Vec<String>) {
    (
        text.into(),
        speakers.iter().map(|s| s.to_string()).collect(),
    )
}

/// 話者1が0〜2秒、話者2が2〜4秒に話し、文字起こしは4秒で1つの発言になる会議。
fn two_speaker_fixture(root: &Path) -> (Storage, String) {
    let turns = "0.000 -- 2.000 speaker_00\n2.000 -- 4.000 speaker_01\n";
    let (s, m) = pending_fixture_with_turns(root, turns);
    let preferences = s.analysis_preferences().unwrap().payload;
    let worker = Path::new(&preferences.standard.executable_path);
    let mut steps = mon_test_worker::steps(worker);
    for step in &mut steps {
        if let Step::WriteFile { text, .. } = step {
            *text = text.replace(
                r#""startUs":2500000,"endUs":3000000"#,
                r#""startUs":0,"endUs":4000000"#,
            );
        }
    }
    mon_test_worker::set_steps(worker, &steps);
    publish_single_wav(&s, &m).unwrap();
    (s, m)
}

#[test]
fn an_utterance_is_split_where_the_speaker_changes_and_stays_split_after_regeneration() {
    with_and_without_old_contents(|clean| {
        let root = tempfile::tempdir().unwrap();
        let (s, m) = two_speaker_fixture(root.path());
        let text = transcribe_meeting(&s, &m);
        // 時刻のない文字起こし（以前の版の会議）は、1つの発言のまま2人を付ける。
        let whole = s.load_current_analysis(&m).unwrap().unwrap();
        assert_eq!(whole.utterances.len(), 1);
        let flow = run_separation(&s, &m, None);
        publish(&s, &flow).unwrap().published_for_test().unwrap();
        clean(&s);
        assert_eq!(lines(&s, &m), [line("点検日です", &["話者1", "話者2"])]);

        // 時刻のある文字起こしは、話者の交代で分ける。
        let regenerate = || {
            let request = Request {
                meeting_id: m.clone(),
                operation_id: Uuid::new_v4().to_string(),
                expected: s.regeneration_admission(&m).unwrap(),
            };
            analysis_flow::regenerate(&s, &request, &never()).unwrap();
            advance(&s);
            let output = transcribe(&s);
            database::set_char_times(&s, &output);
            advance(&s);
            publish(&s, &s.ready_analysis_flows().unwrap()[0])
                .unwrap()
                .published_for_test()
                .unwrap();
        };
        let split = [line("点検日", &["話者1"]), line("です", &["話者2"])];
        // 再生成は、保存済みの話者の区間で分ける。
        regenerate();
        clean(&s);
        assert_ne!(s.load_current_analysis(&m).unwrap().unwrap().id, text);
        assert_eq!(lines(&s, &m), split);
        // 話者分離のやり直しでも、分けた発言の話者は1人ずつ。
        separate_meeting(&s, &m);
        assert_eq!(lines(&s, &m), split);
        let view = s.load_current_analysis(&m).unwrap().unwrap();
        assert_eq!(view.utterances[0].end_us, view.utterances[1].start_us);
    });
}

#[test]
fn separation_splits_unedited_utterances_and_keeps_edits_saved_meanwhile_whole() {
    for edited in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (s, m) = two_speaker_fixture(root.path());
        let text = transcribe_meeting(&s, &m);
        database::set_char_times(&s, &text);
        let flow = run_separation(&s, &m, None);
        // 処理中の編集。`edited` でないときは本文を変えず、最新の本文へ反映する経路だけを通す。
        let base = s.load_current_analysis(&m).unwrap().unwrap();
        let draft = s.create_transcript_draft(&m, &base.id).unwrap();
        let mut payload = draft.payload.clone();
        payload.utterances = vec![UtteranceEdit {
            utterance_id: base.utterances[0].id.clone(),
            effective_text: if edited {
                "直した本文"
            } else {
                "点検日です"
            }
            .into(),
            speaker_ids: vec![],
        }];
        s.save_transcript_draft(&draft.id, draft.lock_version, payload)
            .unwrap();
        publish(&s, &flow).unwrap().published_for_test().unwrap();
        if edited {
            // 同じ長さを話した2人の並びは決まらない。
            let mut whole = lines(&s, &m);
            whole[0].1.sort();
            assert_eq!(whole, [line("直した本文", &["話者1", "話者2"])]);
        } else {
            let split = [line("点検日", &["話者1"]), line("です", &["話者2"])];
            assert_eq!(lines(&s, &m), split);
        }
    }
}

#[test]
fn separation_requires_an_unchanged_confirmed_transcript() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let before_transcript = SeparationRequest {
        meeting_id: m.clone(),
        operation_id: Uuid::new_v4().to_string(),
        expected: s.regeneration_admission(&m).unwrap(),
        num_speakers: None,
    };
    assert!(analysis_flow::separate(&s, &before_transcript, &never()).is_err());
    transcribe_meeting(&s, &m);
    let request = separation_request(&s, &m, None);
    assign(&s, &m, None, Some("確認後の修正"));
    assert!(analysis_flow::separate(&s, &request, &never()).is_err());
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
}

#[test]
fn flow_errors_say_whether_speaker_separation_failed() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let flow = || s.analysis_flow(&m).unwrap().unwrap();
    transcribe_meeting(&s, &m);
    assert!(!flow().speaker_separation);
    // ジョブの登録の前でも、話者分離の工程と分かる。
    analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap();
    assert!(flow().speaker_separation);
    advance(&s);
    let job = flow().diarization_job.unwrap();
    s.finish_job(&job.id, 0, "cancelled", None).unwrap();
    advance(&s);
    assert_eq!(flow().stage, "attention");
    assert!(flow().speaker_separation);
}

#[test]
fn requested_speaker_count_reaches_diarization_of_a_two_track_recording() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = pending_fixture(root.path());
    let audio = std::path::PathBuf::from("meetings").join(&m).join("audio");
    std::fs::copy(
        s.managed_path(&audio.join("mic.caf")).unwrap(),
        s.managed_path(&audio.join("system.caf")).unwrap(),
    )
    .unwrap();
    let system = s
        .register_ready_meeting_asset(&m, &audio.join("system.caf"), "audio/x-caf")
        .unwrap();
    copy_system_track(&s, &system.id);
    publish_single_wav(&s, &m).unwrap();
    // 2つの入力は会議音声1本にまとまり、指定した人数はその音声に適用する。
    let source = s.recorded_analysis_input(&m).unwrap().0;
    assert_eq!(source.tracks.len(), 1);
    assert_eq!(source.tracks[0].kind, "processed");
    transcribe_meeting(&s, &m);
    analysis_flow::separate(&s, &separation_request(&s, &m, Some(3)), &never()).unwrap();
    advance(&s);
    let job = s
        .analysis_flow(&m)
        .unwrap()
        .unwrap()
        .diarization_job
        .unwrap();
    assert_eq!(
        s.fixed_job_input(&job.id).unwrap().0.parameters["diarization"]["tracks"],
        serde_json::json!([{"trackId": source.tracks[0].id, "numSpeakers": 3}])
    );
    // 偽のワーカーは渡された人数を応答の先頭行に返し、違えば処理が失敗する。
    diarize(&s);
    advance(&s);
    assert!(s.analysis_flow(&m).unwrap().unwrap().ready_to_publish);
}

#[test]
fn a_model_that_decides_the_speaker_count_rejects_a_requested_one_before_any_job() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let saved = s.diarization_preferences().unwrap();
    let mut preferences = saved.payload;
    preferences.standard.backend = Some(mon_models::engine::diarization::NEMO_SPEECH.into());
    s.save_diarization_preferences(saved.lock_version, preferences)
        .unwrap();
    let before = s.analysis_flow(&m).unwrap().unwrap().id;
    assert_eq!(
        analysis_flow::separate(&s, &separation_request(&s, &m, Some(2)), &never()).unwrap_err(),
        "このモデルでは話者数を指定できません"
    );
    assert_eq!(s.analysis_flow(&m).unwrap().unwrap().id, before);
    assert_eq!(s.list_jobs(&m).unwrap().len(), 1);
    // 人数の指定がなければ、ジョブはこのモデルの実行条件を固定して始まる。
    analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap();
    advance(&s);
    let flow = s.analysis_flow(&m).unwrap().unwrap();
    let job = flow.diarization_job.expect("diarization job");
    assert_eq!(
        s.fixed_job_input(&job.id).unwrap().0.parameters["diarization"]["engine"]["backend"],
        "nemo-speech-diarization"
    );
}
