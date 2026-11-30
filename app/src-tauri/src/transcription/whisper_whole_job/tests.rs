use super::*;
use crate::storage::{JobKind, Storage};
use std::path::Path;

fn storage_with_audio(root: &Path) -> (Storage, String) {
    let storage = Storage::open(root.to_owned()).unwrap();
    let (import, _, _) = crate::storage::imports::tests::pending_wav(&storage, "wav-import");
    storage.finalize_audio_import(&import.id).unwrap();
    (storage, import.meeting_id)
}

fn fixed_job(storage: &Storage, meeting: &str, name: &str) -> JobSpec {
    let (source, known) = storage.recorded_analysis_input(meeting).unwrap();
    let known_input = known.unwrap();
    let path = storage.root().join("whole-fixture");
    std::fs::write(&path, b"Whisper whole storage test fixture").unwrap();
    let executable = Fingerprint::capture(&path, &|| false).unwrap();
    let profile_snapshot = json!({"profile":"standard","engine":"whisper"});
    let input_hash = source.manifest_hash.clone();
    let parameters = Parameters {
        schema_version: CONTINUOUS_TRANSCRIPTION,
        mode: WHISPER_WHOLE_MODE.into(),
        input_frames: whole_frames(&source, &known_input).unwrap(),
        source,
        known_input,
        engine: Engine {
            executable: executable.clone(),
            model: executable,
            vad_model: None,
            vad_options: None,
            threads: 1,
            use_gpu: false,
        },
        resident_runtime: crate::local_engine::resident::prepare(storage.root(), "whisper")
            .unwrap()
            .unwrap(),
        expected_backend: Backend::Cpu,
        policy_version: POLICY_VERSION,
        max_output_bytes: NonZeroU64::new(whisper_whole::MAX_OUTPUT).unwrap(),
        load_timeout_seconds: MAX_LOAD_SECONDS,
        inference_timeout_seconds: MAX_INFERENCE_SECONDS,
        optimization_version: Some(crate::current_formats::OPTIMIZATION),
        preparation: None,
    };
    JobSpec {
        meeting_id: meeting.into(),
        operation_id: name.into(),
        kind: JobKind::Transcription,
        input_analysis_id: None,
        input_hash,
        profile_snapshot,
        parameters: serde_json::to_value(parameters).unwrap(),
        total_units: None,
    }
}

fn output() -> ResultFile {
    ResultFile {
        device: None,
        sha256: "a".repeat(64),
        segments: vec![super::super::asr::Segment {
            start_us: 200_000,
            end_us: 500_000,
            text: "会議の発言".into(),
        }],
    }
}

#[test]
fn whole_input_review_preserves_the_recognized_segments() {
    let repeated = "再確認が必要です";
    let segments: Vec<_> = (0..5)
        .map(|index| super::super::asr::Segment {
            start_us: index * 5_000_000,
            end_us: (index + 1) * 5_000_000,
            text: if (1..=3).contains(&index) {
                repeated
            } else {
                "通常の発言"
            }
            .into(),
        })
        .collect();
    let ranges = super::super::guard::whole_input_review(&segments, "track");
    assert_eq!(ranges.len(), 1);
    assert_eq!(
        (ranges[0].start_us, ranges[0].end_us),
        (5_000_000, 20_000_000)
    );
    assert_eq!(ranges[0].reason, "repetition_in_whole_input");
    assert_eq!(
        segments
            .iter()
            .filter(|segment| segment.text == repeated)
            .count(),
        3
    );
}

#[test]
fn whisper_whole_reopen_pause_retry_and_publish() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (storage, meeting) = storage_with_audio(&root);
    let spec = fixed_job(&storage, &meeting, "whole-job");
    let job = storage.enqueue_job(spec.clone()).unwrap();
    assert_eq!(storage.enqueue_job(spec.clone()).unwrap().id, job.id);
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, job.id);
    let attempt_id = Cell::new(None);
    let stage_path = std::cell::RefCell::new(None);
    let mut notices = Vec::new();
    let report = |job: crate::storage::JobSnapshot| {
        assert_eq!(job.completed_units, 0);
    };
    let before = JobContext::for_test(&storage, &job.id, &|| false, &report).unwrap();
    assert!(
        run_with_worker(&before, spec.clone(), |request, attempt, _, progress| {
            assert_eq!(request.input_frames.get(), 64_000);
            assert!(request
                .directory
                .to_string_lossy()
                .contains(&attempt.id.to_string()));
            attempt_id.set(Some(attempt.id));
            *stage_path.borrow_mut() = Some(request.directory.to_owned());
            std::fs::write(request.directory.join("result.json"), b"unfinished").unwrap();
            progress(Progress::LoadingModel)?;
            assert!(storage.request_pause_for_recording()?);
            // A delayed worker success must lose the race with the pause.
            Ok(Some(output()))
        })
        .unwrap()
        .is_none()
    );
    let paused = storage.get_job(&job.id).unwrap();
    assert_eq!(paused.state, "paused");
    assert!(paused.output_analysis_id.is_none());
    assert!(storage
        .save_job_checkpoint(&job.id, 0, 1, json!({"restart":true}))
        .is_err());
    let staging = stage_path.into_inner().unwrap();
    assert!(!staging.exists());
    std::fs::create_dir(&staging).unwrap();
    std::fs::write(staging.join("result.json"), b"previous process").unwrap();
    drop(storage);

    let storage = Storage::open(root).unwrap();
    assert_eq!(
        storage.fixed_job_input(&job.id).unwrap(),
        (spec.clone(), Some(json!({"restart":true})))
    );
    storage.resume_job(&job.id).unwrap();
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, job.id);
    assert!(storage
        .save_job_checkpoint(&job.id, 0, 0, json!({"result":"old"}))
        .is_err());
    assert!(storage
        .save_job_checkpoint(&job.id, 0, 1, json!({"restart":true}))
        .is_err());
    let resumed = JobContext::for_test(&storage, &job.id, &|| false, &report).unwrap();
    let error = run_with_worker(&resumed, spec.clone(), |request, attempt, _, _| {
        assert_ne!(attempt.id, attempt_id.get().unwrap());
        assert_eq!(request.input_frames.get(), 64_000);
        assert!(!staging.exists());
        Err("simulated whole-worker failure".into())
    });
    assert_eq!(error.unwrap_err(), "simulated whole-worker failure");
    let failed = storage
        .finish_job(&job.id, 0, "failed", Some("fixture"))
        .unwrap();
    let checkpoint = storage.fixed_job_input(&job.id).unwrap().1;
    let retry = storage
        .enqueue_retry_job(&failed, &spec, checkpoint.as_ref(), "retry")
        .unwrap();
    assert_eq!(
        storage
            .enqueue_retry_job(&failed, &spec, checkpoint.as_ref(), "retry")
            .unwrap()
            .id,
        retry.id
    );
    assert_eq!(retry.retry_of_job_id.as_deref(), Some(job.id.as_str()));
    let (retried_spec, checkpoint) = storage.fixed_job_input(&retry.id).unwrap();
    assert_eq!(retried_spec.parameters, spec.parameters);
    assert!(checkpoint.is_none());
    assert!(storage.load_current_analysis(&meeting).unwrap().is_none());
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, retry.id);
    let callbacks = std::cell::RefCell::new(&mut notices);
    let report = |job: crate::storage::JobSnapshot| {
        if let Some(progress) = job.execution_progress {
            callbacks.borrow_mut().push(progress.phase);
        }
    };
    let context = JobContext::for_test(&storage, &retry.id, &|| false, &report).unwrap();
    let candidate = run_with_worker(&context, retried_spec, |request, attempt, _, progress| {
        assert_ne!(attempt.id, attempt_id.get().unwrap());
        assert_eq!(request.input_frames.get(), 64_000);
        progress(Progress::ReadingAudio(64_000))?;
        progress(Progress::Decoding(100))?;
        Ok(Some(output()))
    })
    .unwrap()
    .unwrap();
    let complete = storage.get_job(&retry.id).unwrap();
    assert_eq!(complete.state, "succeeded");
    assert_eq!(
        complete.output_analysis_id.as_deref(),
        Some(candidate.as_str())
    );
    assert_eq!(
        notices,
        [
            "preparing",
            "whisper_reading",
            "whisper_decoding",
            "whisper_verifying",
            "whisper_saving"
        ]
    );
    let lock = storage.get_meeting(&meeting).unwrap().unwrap().lock_version;
    storage
        .commit_analysis_candidate(&meeting, &candidate, lock, false)
        .unwrap();
    let view = storage.load_current_analysis(&meeting).unwrap().unwrap();
    assert_eq!(view.utterances[0].recognized_text, "会議の発言");
    let config: String = crate::storage::with_test_database(&storage, |db| {
        db.query_row(
            "SELECT config_json FROM analysis_revisions WHERE id=?1",
            [&candidate],
            |row| row.get(0),
        )
    })
    .unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["transcriptionMode"], WHISPER_WHOLE_MODE);
    assert_eq!(config["resultSha256"], "a".repeat(64));
    assert_eq!(config["backend"], "cpu");

    let draft = storage
        .create_transcript_draft(&meeting, &candidate)
        .unwrap();
    let mut payload = draft.payload;
    payload.utterances.push(
        serde_json::from_value(json!({
            "utterance_id": view.utterances[0].id,
            "effective_text": "保持する編集",
            "speaker_ids": [],
        }))
        .unwrap(),
    );
    let edited = storage
        .save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap();
    for outcome in ["cancelled", "failed"] {
        let mut next = spec.clone();
        next.operation_id = format!("edited-{outcome}");
        let next_job = storage.enqueue_job(next.clone()).unwrap();
        assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, next_job.id);
        let context = JobContext::for_test(&storage, &next_job.id, &|| false, &|_| {}).unwrap();
        let result = run_with_worker(&context, next, |_, _, _, _| {
            let mut result = output();
            if outcome == "cancelled" {
                storage.request_job_pause(&next_job.id, "user")?;
            } else {
                result.sha256 = "invalid".into();
            }
            Ok(Some(result))
        });
        if outcome == "cancelled" {
            assert!(result.unwrap().is_none());
            assert_eq!(storage.get_job(&next_job.id).unwrap().state, "paused");
            storage.finish_job(&next_job.id, 0, outcome, None).unwrap();
        } else {
            assert!(result.is_err());
            storage
                .finish_job(&next_job.id, 0, outcome, Some("invalid-result"))
                .unwrap();
        }
        assert!(storage
            .get_job(&next_job.id)
            .unwrap()
            .output_analysis_id
            .is_none());
        assert_eq!(
            storage.load_current_analysis(&meeting).unwrap().unwrap().id,
            candidate
        );
        let saved = storage.load_transcript_draft(&meeting).unwrap().unwrap();
        assert_eq!(saved.payload, edited.payload);
    }
}

#[test]
fn whisper_whole_rejects_gap_and_default_admission_keeps_v4() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (storage, meeting) = storage_with_audio(&root);
    let mut spec = fixed_job(&storage, &meeting, "whole-with-gap");
    let mut parameters = Parameters::from_spec(&spec).unwrap();
    crate::storage::with_test_database(&storage, |db| {
        db.execute(
            "INSERT INTO audio_gaps(id,track_id,start_us,end_us,reason_code,recovered) VALUES('fixture-gap',?1,1000000,2000000,'meeting_input_missing',0)",
            [&parameters.source.tracks[0].id],
        )
    }).unwrap();
    let (source, known) = storage.recorded_analysis_input(&meeting).unwrap();
    parameters.source = source;
    parameters.known_input = known.unwrap();
    let engine = parameters.engine.asr();
    assert!(whole_frames(&parameters.source, &parameters.known_input).is_err());
    spec.parameters = serde_json::to_value(parameters).unwrap();
    assert!(storage.enqueue_job(spec).is_err());
    let legacy =
        super::super::enqueue(&storage, &meeting, "default-whisper", engine, "standard").unwrap();
    let (fixed, _) = storage.fixed_job_input(&legacy.id).unwrap();
    assert_eq!(fixed.parameters["schemaVersion"], 4);
    assert!(fixed.parameters.get("mode").is_none());
    assert!(legacy.total_units.is_some());
}
