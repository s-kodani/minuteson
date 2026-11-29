//! Measure the device before freezing a new whole-input job.
use super::*;
use crate::storage::Storage;
use std::path::Path;

const HOST_HEADROOM: u64 = 6 * 1024 * 1024 * 1024;
const PREDICTION_LIMIT_MILLIS: u64 = 45 * 60 * 1000;
const MIN_DEADLINE_SECONDS: u64 = 180;
const DEADLINE_MARGIN: u64 = 3;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Preparation {
    pub device: Device,
    probe_frames: NonZeroU64,
    inference_millis: NonZeroU64,
}

pub(super) fn deadline(preparation: &Preparation, frames: NonZeroU64) -> Option<u64> {
    if preparation.probe_frames > frames
        || preparation.probe_frames.get() > whisper_whole::MAX_PROBE_FRAMES
    {
        return None;
    }
    let estimated = preparation
        .inference_millis
        .get()
        .checked_mul(frames.get())?
        .div_ceil(preparation.probe_frames.get());
    if estimated > PREDICTION_LIMIT_MILLIS {
        return None;
    }
    let deadline = estimated
        .checked_mul(DEADLINE_MARGIN)?
        .div_ceil(1000)
        .max(MIN_DEADLINE_SECONDS);
    (deadline <= MAX_INFERENCE_SECONDS).then_some(deadline)
}

pub(super) fn has_host_headroom() -> bool {
    crate::generation::available_memory().is_ok_and(|available| available >= HOST_HEADROOM)
}

fn catalog_medium(model: &Fingerprint) -> bool {
    let Ok(catalog) = serde_json::from_str::<Value>(include_str!(
        "../../../../model-catalog/whisper-network.json"
    )) else {
        return false;
    };
    catalog["files"].as_array().is_some_and(|files| {
        files.iter().any(|file| {
            file["relativePath"] == "models/ggml-medium.bin"
                && file["role"] == "asr"
                && file["expectedHash"].as_str() == Some(model.sha256.as_str())
                && file["expectedSize"].as_u64() == Some(model.size)
        })
    })
}

#[cfg(test)]
thread_local! { pub(in crate::transcription) static FORCE_V4: Cell<bool> = const { Cell::new(false) }; }

fn choose_worker(runtime: &Snapshot) -> Option<(Snapshot, Backend)> {
    let (worker, backend) = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        (runtime.clone(), Backend::Metal)
    } else if cfg!(windows) {
        (runtime.accelerated().ok()?, Backend::Vulkan)
    } else {
        return None;
    };
    (worker.whisper_whole_input == Some(2)).then_some((worker, backend))
}

fn measure(
    root: &Path,
    worker: &Snapshot,
    backend: Backend,
    engine: &AsrConfig,
    audio: &Fingerprint,
    frames: NonZeroU64,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Preparation>, String> {
    let proof = worker.resolve(root)?;
    let stage = tempfile::Builder::new()
        .prefix(".whisper-preparation-")
        .tempdir_in(root)
        .map_err(|e| e.to_string())?;
    let directory = stage.path().canonicalize().map_err(|e| e.to_string())?;
    let probe_frames = frames.min(NonZeroU64::new(whisper_whole::MAX_PROBE_FRAMES).unwrap());
    let output_limit = NonZeroU64::new(256 * 1024).unwrap();
    let request = Request {
        worker: &proof,
        model: &engine.model,
        audio,
        directory: &directory,
        input_frames: probe_frames,
        max_output_bytes: output_limit,
        threads: engine.threads,
        backend,
        device: DeviceCheck::Measure,
        vad: engine
            .vad_options
            .filter(|v| v.enabled)
            .zip(engine.vad_model.as_ref())
            .map(|(options, model)| (model, options)),
        load_timeout: Duration::from_secs(MAX_LOAD_SECONDS),
        inference_timeout: Duration::from_secs(120),
    };
    let mut started = None;
    let result = whisper_whole::run(
        &request,
        Attempt::new(Mode::WhisperWholeInput, probe_frames, output_limit),
        cancelled,
        &mut |progress| {
            if matches!(progress, Progress::Preprocessing) {
                started = Some(Instant::now());
            }
            Ok(())
        },
    );
    stage.close().map_err(|e| e.to_string())?;
    let Some(result) = result? else {
        return Ok(None);
    };
    let Some(evidence) = result.device else {
        return Ok(None);
    };
    // Silence can complete a probe without measuring normal decoding load.
    if evidence.available_bytes < whisper_whole::DEVICE_HEADROOM
        || result
            .segments
            .iter()
            .map(|s| s.text.chars().count())
            .sum::<usize>()
            < 8
    {
        return Ok(None);
    }
    let millis = started.map(|time| time.elapsed().as_millis()).unwrap_or(0);
    let Some(inference_millis) = u64::try_from(millis).ok().and_then(NonZeroU64::new) else {
        return Ok(None);
    };
    Ok(Some(Preparation {
        device: evidence.device,
        probe_frames,
        inference_millis,
    }))
}

pub(in crate::transcription) fn parameters(
    storage: &Storage,
    meeting: &str,
    source: &RecordedAudioPlan,
    known_input: Option<&KnownInput>,
    engine: &AsrConfig,
    runtime: Option<&Snapshot>,
    optimization_version: Option<u32>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Value>, String> {
    #[cfg(test)]
    if FORCE_V4.with(Cell::get) {
        return Ok(None);
    }
    if engine.backend.is_some() || !catalog_medium(&engine.model) || !has_host_headroom() {
        return Ok(None);
    }
    let Some(known_input) = known_input else {
        return Ok(None);
    };
    let Ok(input_frames) = whole_frames(source, known_input) else {
        return Ok(None);
    };
    let Some((resident_runtime, expected_backend)) = runtime.and_then(choose_worker) else {
        return Ok(None);
    };
    let track = &source.tracks[0];
    let path = storage.meeting_mix_path(meeting, track)?;
    let audio = Fingerprint::capture(&path, cancelled)?;
    if audio.sha256 != track.chunks[0].hash {
        return Err("準備する会議音声が固定した入力と一致しません".into());
    }
    let measured = measure(
        storage.root(),
        &resident_runtime,
        expected_backend,
        engine,
        &audio,
        input_frames,
        cancelled,
    );
    if cancelled() {
        return Err("文字起こしの準備を中断しました".into());
    }
    let Ok(Some(preparation)) = measured else {
        return Ok(None);
    };
    let Some(inference_timeout_seconds) = deadline(&preparation, input_frames) else {
        return Ok(None);
    };
    if !has_host_headroom() {
        return Ok(None);
    }
    serde_json::to_value(Parameters {
        schema_version: CONTINUOUS_TRANSCRIPTION,
        mode: WHISPER_WHOLE_MODE.into(),
        source: source.clone(),
        known_input: known_input.clone(),
        engine: Engine {
            executable: engine.executable.clone(),
            model: engine.model.clone(),
            vad_model: engine.vad_model.clone(),
            vad_options: engine.vad_options,
            threads: engine.threads,
            use_gpu: engine.use_gpu,
        },
        resident_runtime,
        expected_backend,
        input_frames,
        policy_version: 2,
        max_output_bytes: NonZeroU64::new(whisper_whole::MAX_OUTPUT).unwrap(),
        load_timeout_seconds: MAX_LOAD_SECONDS,
        inference_timeout_seconds,
        optimization_version,
        preparation: Some(preparation),
    })
    .map(Some)
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prediction_sets_a_floor_and_rejects_slow_or_invalid_measurements() {
        let frames = |n| NonZeroU64::new(n * RATE).unwrap();
        let mut preparation = Preparation {
            device: Device::Metal {
                registry_id: "12".into(),
                os_build: "26B131".into(),
            },
            probe_frames: frames(60),
            inference_millis: NonZeroU64::new(6_001).unwrap(),
        };
        assert_eq!(deadline(&preparation, frames(60)), Some(180));
        assert_eq!(deadline(&preparation, frames(7200)), Some(2161));
        assert_eq!(deadline(&preparation, frames(59)), None);
        preparation.inference_millis = NonZeroU64::new(22_500).unwrap();
        assert_eq!(deadline(&preparation, frames(7200)), Some(8100));
        preparation.inference_millis = NonZeroU64::new(22_501).unwrap();
        assert_eq!(deadline(&preparation, frames(7200)), None);
        preparation.inference_millis = NonZeroU64::MAX;
        assert_eq!(deadline(&preparation, frames(7200)), None);
    }
}
