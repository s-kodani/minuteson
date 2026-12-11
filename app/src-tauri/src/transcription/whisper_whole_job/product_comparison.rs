use crate::local_engine::Fingerprint;
use crate::{
    audio_import,
    local_engine::resident::{self, Snapshot},
    storage::{transcription::whisper_whole::Parameters, Storage},
};
use mon_processing::transcription::{asr::AsrConfig, vad::VadOptions, with_forced_v4};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Instant;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

fn input_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("{name} is required")))
        .canonicalize()
        .unwrap()
}

fn pcm_hash(path: &Path) -> (String, u64) {
    let mut file = File::open(path).unwrap();
    let size = file.metadata().unwrap().len();
    let layout = crate::audio::wave::inspect(&mut file, size).unwrap();
    file.seek(SeekFrom::Start(layout.data_offset)).unwrap();
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 65536];
    let mut stream = file.take(layout.frames * 2);
    loop {
        let read = stream.read(&mut buffer).unwrap();
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    assert_eq!(stream.limit(), 0);
    (
        mon_core::hash::sha256_output_hex(digest.finalize()),
        layout.frames,
    )
}

fn contains_metal_log(directory: &Path) -> bool {
    fs::read_dir(directory).unwrap().flatten().any(|entry| {
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        if kind.is_dir() {
            contains_metal_log(&entry.path())
        } else {
            kind.is_file()
                && entry.file_name() == "stderr.log"
                && fs::read_to_string(entry.path()).is_ok_and(|log| {
                    log.contains("whisper_backend_init_gpu: using MTL0 backend")
                        && !log
                            .contains("whisper_backend_init_gpu: failed to initialize MTL0 backend")
                })
        }
    })
}

#[test]
#[ignore = "explicit package, catalog Medium, approved synthetic WAV and fresh report required"]
fn whisper_whole_product_comparison() {
    let cancelled = || false;
    let bundle = input_path("MON_WHOLE_PRODUCT_BUNDLE");
    let wave = input_path("MON_WHOLE_PRODUCT_WAV");
    let report = PathBuf::from(std::env::var_os("MON_WHOLE_PRODUCT_REPORT").unwrap());
    assert!(report.is_absolute() && !report.exists());
    let which = std::env::var("MON_WHOLE_PRODUCT_MODE").unwrap();
    let expect_whole = match which.as_str() {
        "v4" => false,
        "v5" => true,
        _ => panic!("use v4 or v5"),
    };
    let worker_name = if cfg!(windows) {
        "whisper/mon-whisper-worker.exe"
    } else {
        "mon-whisper-worker"
    };
    let capture = |path: &Path| Fingerprint::capture(path, &cancelled).unwrap();
    let executable = capture(&bundle.join(worker_name));
    let model = capture(&input_path("MON_WHOLE_PRODUCT_MODEL"));
    let vad = std::env::var_os("MON_WHOLE_PRODUCT_VAD")
        .map(|_| capture(&input_path("MON_WHOLE_PRODUCT_VAD")));
    let options = VadOptions {
        enabled: vad.is_some(),
        ..Default::default()
    };
    let model_hash = model.sha256.clone();
    let vad_hash = vad.as_ref().map(|p| p.sha256.clone());
    let engine = AsrConfig {
        executable: Some(executable.clone()),
        model,
        vad_model: vad,
        vad_options: Some(options),
        threads: 4,
        use_gpu: false,
        backend: None,
    };
    let trial = tempfile::tempdir().unwrap();
    let root = trial.path().canonicalize().unwrap();
    let storage = Storage::open(root.clone()).unwrap();
    let selected = audio_import::inspect(&wave, &executable, &root, &cancelled).unwrap();
    let source_hash = selected.proof.sha256.clone();
    let imported = audio_import::import(
        &storage,
        selected,
        &executable,
        "合成会議",
        "whisper-product-import",
        &cancelled,
        &|_, _| {},
    )
    .unwrap();
    let (plan, _) = storage
        .recorded_analysis_input(&imported.meeting_id)
        .unwrap();
    let meeting_wave = storage
        .meeting_mix_path(&imported.meeting_id, &plan.tracks[0])
        .unwrap();
    let (pcm_sha, frames) = pcm_hash(&meeting_wave);
    assert_eq!(pcm_hash(&wave), (pcm_sha.clone(), frames));
    assert!(
        matches!(frames / 16_000 / 60, 15 | 60 | 120),
        "use the agreed synthetic corpus"
    );
    let mix_hash = capture(&meeting_wave).sha256;
    let started = Instant::now();
    let job = resident::with_test_bundle(&root, &bundle, || {
        with_forced_v4(!expect_whole, || {
            super::super::enqueue_cancellable(
                &storage,
                &imported.meeting_id,
                "whisper-product-comparison",
                engine,
                "standard",
                &cancelled,
            )
        })
    })
    .unwrap()
    .unwrap();
    let registered_ms = started.elapsed().as_millis();
    assert_eq!(
        job.whisper_whole_input, expect_whole,
        "saved mode differs from requested comparison"
    );
    let (spec, _) = storage.fixed_job_input(&job.id).unwrap();
    assert_eq!(
        spec.parameters["schemaVersion"],
        if expect_whole { 5 } else { 4 }
    );
    assert_eq!(
        storage.acquire_local_inference_job().unwrap().unwrap().id,
        job.id
    );
    let pause = std::env::var_os("MON_WHOLE_PRODUCT_RECORDING_PAUSE").is_some();
    if pause {
        assert!(expect_whole);
        let requested = Cell::new(false);
        let outcome = super::super::process(&storage, &job.id, &cancelled, &|snapshot| {
            if !requested.get()
                && snapshot
                    .execution_progress
                    .is_some_and(|p| p.phase == "whisper_decoding")
            {
                assert!(storage.request_pause_for_recording().unwrap());
                requested.set(true);
            }
        })
        .unwrap();
        assert!(requested.get() && outcome.is_none());
        let paused = storage.get_job(&job.id).unwrap();
        assert_eq!(paused.state, "paused");
        assert_eq!(paused.completed_units, 0);
        assert!(paused.output_analysis_id.is_none());
        let (after_pause, checkpoint) = storage.fixed_job_input(&job.id).unwrap();
        assert_eq!(checkpoint, Some(json!({"restart":true})));
        assert_eq!(after_pause.parameters, spec.parameters);
        storage.resume_recording_jobs().unwrap();
        assert_eq!(
            storage.acquire_local_inference_job().unwrap().unwrap().id,
            job.id
        );
    }
    let phases = RefCell::new(BTreeMap::new());
    let candidate = super::super::process(&storage, &job.id, &cancelled, &|job| {
        if let Some(progress) = job.execution_progress {
            phases
                .borrow_mut()
                .entry(progress.phase)
                .or_insert_with(|| started.elapsed().as_millis());
        }
    })
    .unwrap()
    .unwrap();
    let saved_ms = started.elapsed().as_millis();
    let saved = storage.get_job(&job.id).unwrap();
    assert_eq!(saved.state, "succeeded");
    assert_eq!(
        saved.output_analysis_id.as_deref(),
        Some(candidate.as_str())
    );
    let backend = if cfg!(windows) { "vulkan" } else { "metal" };
    let (worker_hash, device) = if expect_whole {
        let fixed = Parameters::from_spec(&spec).unwrap();
        assert_eq!(json!(fixed.expected_backend), backend);
        (
            fixed.resident_runtime.sha256,
            spec.parameters["preparation"]["device"].clone(),
        )
    } else if cfg!(windows) {
        let (_, checkpoint) = storage.fixed_job_input(&job.id).unwrap();
        let checkpoint = checkpoint.unwrap();
        assert_eq!(checkpoint["acceleration"]["backend"], "vulkan");
        let log = checkpoint["acceleration"]["log"].as_str().unwrap();
        assert!(!log.contains("whisper_backend_init_gpu: failed to initialize Vulkan0 backend"));
        let snapshot: Snapshot =
            serde_json::from_value(spec.parameters["residentRuntime"].clone()).unwrap();
        let uuid = checkpoint["acceleration"]["adapter"]["uuid"]
            .as_str()
            .unwrap();
        (
            snapshot.accelerated().unwrap().sha256,
            json!({"kind":"vulkan","deviceUuid":uuid}),
        )
    } else {
        assert!(
            contains_metal_log(&root),
            "v4 did not report successful Metal initialization"
        );
        (
            spec.parameters["residentRuntime"]["sha256"]
                .as_str()
                .unwrap()
                .to_owned(),
            Value::Null,
        )
    };
    let lock = storage
        .get_meeting(&imported.meeting_id)
        .unwrap()
        .unwrap()
        .lock_version;
    storage
        .commit_analysis_candidate(&imported.meeting_id, &candidate, lock, false)
        .unwrap();
    let published_ms = started.elapsed().as_millis();
    drop(storage);
    let storage = Storage::open(root.clone()).unwrap();
    let reopened = storage
        .load_current_analysis(&imported.meeting_id)
        .unwrap()
        .unwrap();
    assert_eq!(reopened.id, candidate);
    assert!(!reopened.utterances.is_empty());
    let utterances: Vec<_> = reopened.utterances.into_iter().map(|utterance|
        json!({"startUs":utterance.start_us,"endUs":utterance.end_us,"recognizedText":utterance.recognized_text})
    ).collect();
    let summary = json!({
        "mode":which,"backend":backend,"device":device,
        "inferenceTimeoutSeconds":spec.parameters["inferenceTimeoutSeconds"],
        "inputSha256":source_hash,"pcmSha256":pcm_sha,"storedWaveSha256":mix_hash,"frames":frames,
        "workerSha256":worker_hash,"modelSha256":model_hash,"vadSha256":vad_hash,
        "threads":4,"jobId":job.id,"analysisId":reopened.id,
        "recordingPauseExercised":pause,
        "registeredMs":registered_ms,"savedMs":saved_ms,"publishedMs":published_ms,
        "phasesMs":phases.into_inner(),"reviewRanges":reopened.review_ranges,"utterances":utterances,
    });
    let mut output = File::options()
        .create_new(true)
        .write(true)
        .open(report)
        .unwrap();
    output
        .write_all(&serde_json::to_vec_pretty(&summary).unwrap())
        .unwrap();
}
