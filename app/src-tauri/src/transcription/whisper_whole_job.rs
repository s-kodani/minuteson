//! 固定版の Whisper ワーカーに会議 WAV 全体を渡し、確定した結果だけを保存する。

use super::asr::AsrConfig;
use super::continuous::{Attempt, Mode};
use super::vad::VadOptions;
use super::whisper_whole::{self, Backend, Device, DeviceCheck, Progress, Request, ResultFile};
use crate::analysis_worker::job_context::JobContext;
use crate::current_formats::{CONTINUOUS_TRANSCRIPTION, WHISPER_WHOLE_MODE};
use crate::local_engine::{resident::Snapshot, Fingerprint};
use crate::storage::model_profiles::jobs::{self as managed, Execution};
use crate::storage::{
    AnalysisInput, ExecutionProgress, JobSpec, KnownInput, RecordedAudioPlan, UtteranceInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

const RATE: u64 = 16_000;
const POLICY_VERSION: u32 = 1;
const MAX_LOAD_SECONDS: u64 = 120;
const MAX_INFERENCE_SECONDS: u64 = 4 * 3600;

pub(super) mod admission;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Engine {
    executable: Fingerprint,
    model: Fingerprint,
    vad_model: Option<Fingerprint>,
    vad_options: Option<VadOptions>,
    threads: u32,
    use_gpu: bool,
}

impl Engine {
    // 管理モデルの既存の照合に使う。ワーカーが受け取るのは Request の各項目だけ。
    fn asr(&self) -> AsrConfig {
        AsrConfig {
            executable: self.executable.clone(),
            model: self.model.clone(),
            vad_model: self.vad_model.clone(),
            vad_options: self.vad_options,
            threads: self.threads,
            use_gpu: self.use_gpu,
            backend: None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Parameters {
    schema_version: u32,
    mode: String,
    source: RecordedAudioPlan,
    known_input: KnownInput,
    engine: Engine,
    resident_runtime: Snapshot,
    expected_backend: Backend,
    input_frames: NonZeroU64,
    policy_version: u32,
    max_output_bytes: NonZeroU64,
    load_timeout_seconds: u64,
    inference_timeout_seconds: u64,
    optimization_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preparation: Option<admission::Preparation>,
}

impl Parameters {
    fn decode(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())
    }

    fn from_spec(spec: &JobSpec) -> Result<Self, String> {
        let parameters = Self::decode(&spec.parameters)?;
        let frames = whole_frames(&parameters.source, &parameters.known_input)?;
        if parameters.schema_version != CONTINUOUS_TRANSCRIPTION
            || parameters.mode != WHISPER_WHOLE_MODE
            || parameters.source.manifest_hash != spec.input_hash
            || spec.total_units.is_some()
            || parameters.input_frames != frames
            || match parameters.preparation.as_ref() {
                Some(preparation) => {
                    parameters.policy_version != 2
                        || !preparation.device.matches(parameters.expected_backend)
                        || admission::deadline(preparation, frames)
                            != Some(parameters.inference_timeout_seconds)
                }
                None => {
                    parameters.policy_version != POLICY_VERSION
                        || (parameters.expected_backend != Backend::Cpu
                            && !parameters.engine.use_gpu)
                }
            }
            || parameters.max_output_bytes.get() > whisper_whole::MAX_OUTPUT
            || !(1..=MAX_LOAD_SECONDS).contains(&parameters.load_timeout_seconds)
            || !(1..=MAX_INFERENCE_SECONDS).contains(&parameters.inference_timeout_seconds)
            || parameters.resident_runtime.gpu.is_some()
            || parameters.resident_runtime.continuous_vad
            || parameters.optimization_version != Some(crate::current_formats::OPTIMIZATION)
            || (parameters.engine.vad_model.is_some() && parameters.engine.vad_options.is_none())
            || (parameters
                .engine
                .vad_options
                .is_some_and(|options| options.enabled)
                && parameters.engine.vad_model.is_none())
        {
            return Err("Whisper 全体入力の固定条件が一致しません".into());
        }
        parameters.resident_runtime.accepts("whisper")?;
        parameters.engine.asr().validate_settings()?;
        Ok(parameters)
    }
}

fn whole_frames(source: &RecordedAudioPlan, known: &KnownInput) -> Result<NonZeroU64, String> {
    known.validate(source)?;
    let [track] = source.tracks.as_slice() else {
        return Err("Whisper 全体入力には単一の会議 WAV が必要です".into());
    };
    let [chunk] = track.chunks.as_slice() else {
        return Err("Whisper 全体入力には単一の会議 WAV が必要です".into());
    };
    let [run] = known.runs.as_slice() else {
        return Err("Whisper 全体入力には欠損のない保存区間が必要です".into());
    };
    let frames = track.total_frames()?;
    if track.kind != "processed"
        || track.sample_rate != RATE as u32
        || track.channels != 1
        || track.start_us != 0
        || run.start_us != 0
        || run.end_us != known.duration_us
        || run.end_us != track.end_us
        || run.first_frame != 0
        || run.end_frame != frames
        || u64::try_from(chunk.frames).ok() != Some(frames)
        || known.gaps.iter().any(|gap| !gap.recovered)
        || frames > whisper_whole::MAX_FRAMES
    {
        return Err("Whisper 全体入力に使える会議 WAV の範囲が一致しません".into());
    }
    NonZeroU64::new(frames).ok_or_else(|| "処理対象フレームがありません".into())
}

pub(crate) fn fixed_engine(parameters: &Value) -> Result<AsrConfig, String> {
    Ok(Parameters::decode(parameters)?.engine.asr())
}

pub(crate) fn validate_spec(spec: &JobSpec) -> Result<(), String> {
    Parameters::from_spec(spec).map(|_| ())
}

pub(crate) fn validate_restart(units: i64, checkpoint: Option<&Value>) -> Result<(), String> {
    if units != 0 || checkpoint.is_some_and(|value| *value != json!({"restart":true})) {
        return Err("Whisper 全体入力の再開情報が不正です".into());
    }
    Ok(())
}

pub(crate) fn verify_candidate(
    spec: &JobSpec,
    job: &crate::storage::JobSnapshot,
    config: &Value,
) -> Result<(), String> {
    let parameters = Parameters::from_spec(spec)?;
    if config["transcriptionMode"] != WHISPER_WHOLE_MODE
        || config["jobId"] != job.id
        || config["specHash"] != job.spec_hash
        || config["attempt"] != job.attempt
        || config["retryOfJobId"] != json!(job.retry_of_job_id)
        || config["workerSha256"] != parameters.resident_runtime.sha256
        || config["backend"] != json!(parameters.expected_backend)
        || config["inputFrames"] != parameters.input_frames.get()
        || parameters
            .preparation
            .as_ref()
            .is_some_and(|p| config["device"] != json!(p.device))
        || !config["resultSha256"]
            .as_str()
            .is_some_and(crate::model_download_ipc::hash)
    {
        return Err("Whisper 全体入力の結果と固定した実行条件が一致しません".into());
    }
    Ok(())
}

pub(super) fn run(context: &JobContext<'_>, spec: JobSpec) -> Result<Option<String>, String> {
    run_with_worker(context, spec, whisper_whole::run)
}

fn run_with_worker(
    context: &JobContext<'_>,
    spec: JobSpec,
    run_worker: impl FnOnce(
        &Request<'_>,
        Attempt,
        &dyn Fn() -> bool,
        &mut dyn FnMut(Progress) -> Result<(), String>,
    ) -> Result<Option<ResultFile>, String>,
) -> Result<Option<String>, String> {
    let parameters = Parameters::from_spec(&spec)?;
    let snapshot = context.snapshot()?;
    let progress = context.progress_scope();
    let checked = Cell::new(None::<Instant>);
    let stopped = Cell::new(false);
    let cancelled = || {
        if context.stopping() || stopped.get() {
            return true;
        }
        if checked
            .get()
            .is_none_or(|time| time.elapsed() >= Duration::from_millis(50))
        {
            stopped.set(!context.is_running().unwrap_or(false));
            checked.set(Some(Instant::now()));
        }
        stopped.get()
    };
    let result = (|| {
        let optimization =
            crate::processing_optimization::Scope::enter(parameters.optimization_version)?;
        let verify_source = || {
            let (source, known) = context.audio().recorded_input()?;
            if source != parameters.source || known.as_ref() != Some(&parameters.known_input) {
                return Err("固定した録音入力・欠損が変更されています".into());
            }
            Ok::<(), String>(())
        };
        let report = |phase: &str, phase_completed, phase_total| {
            context.emit_job(progress.update(ExecutionProgress {
                phase: phase.into(),
                completed: 0,
                total: 1,
                phase_completed,
                phase_total,
            })?);
            Ok::<(), String>(())
        };
        report("preparing", 0, 0)?;
        let engine = parameters.engine.asr();
        engine.verify(&cancelled)?;
        managed::verify(&spec.profile_snapshot, Execution::Asr(&engine), &cancelled)?;
        verify_source()?;
        if context.audio().verify_retained(&cancelled)? != parameters.source {
            return Err("固定した会議音声が変更されています".into());
        }
        let track = &parameters.source.tracks[0];
        let wave = context.audio().mix_path(track)?;
        let audio = Fingerprint::capture_retained(&wave, &cancelled)?;
        let asset = &track.chunks[0];
        if audio.path != wave || audio.sha256 != asset.hash || audio.size != asset.size as u64 {
            return Err("文字起こしに使う会議音声が固定した入力と一致しません".into());
        }
        let worker = context.resolve_worker(&parameters.resident_runtime)?;
        if parameters.preparation.is_some() && !admission::has_host_headroom() {
            return Err("Whisper 全体入力に使えるメモリが不足しています".into());
        }
        let attempt = Attempt::new(
            Mode::WhisperWholeInput,
            parameters.input_frames,
            parameters.max_output_bytes,
        );
        let stage = context.artifacts().attempt_directory(&attempt.id)?;
        let directory = stage.path().canonicalize().map_err(|e| e.to_string())?;
        let vad = engine
            .vad_options
            .filter(|options| options.enabled)
            .zip(engine.vad_model.as_ref())
            .map(|(options, model)| (model, options));
        let request = Request {
            worker: &worker,
            model: &engine.model,
            audio: &audio,
            directory: &directory,
            input_frames: parameters.input_frames,
            max_output_bytes: parameters.max_output_bytes,
            threads: engine.threads,
            backend: parameters.expected_backend,
            device: parameters
                .preparation
                .as_ref()
                .map_or(DeviceCheck::Legacy, |p| DeviceCheck::Require(&p.device)),
            vad,
            load_timeout: Duration::from_secs(parameters.load_timeout_seconds),
            inference_timeout: Duration::from_secs(parameters.inference_timeout_seconds),
        };
        let mut last_notice = None::<(&str, Instant)>;
        let output = run_worker(&request, attempt, &cancelled, &mut |event| {
            let (phase, done, total) = match event {
                Progress::LoadingModel => ("whisper_loading", 0, 0),
                Progress::ReadingAudio(frames) => (
                    "whisper_reading",
                    frames as usize,
                    parameters.input_frames.get() as usize,
                ),
                Progress::Preprocessing => ("whisper_preprocessing", 0, 0),
                Progress::Decoding(percent) => ("whisper_decoding", usize::from(percent), 100),
            };
            if last_notice.is_none_or(|(previous, time)| {
                previous != phase || time.elapsed() >= Duration::from_millis(200)
            }) || (total != 0 && done == total)
            {
                report(phase, done, total)?;
                last_notice = Some((phase, Instant::now()));
            }
            Ok(())
        })?;
        let Some(output) = output else {
            return Ok(None);
        };
        stage.close().map_err(|error| error.to_string())?;
        report("whisper_verifying", 0, 0)?;
        verify_source()?;
        engine.verify(&cancelled)?;
        managed::verify(&spec.profile_snapshot, Execution::Asr(&engine), &cancelled)?;
        optimization.finish(&cancelled)?;
        if cancelled() || !context.is_running()? {
            return Ok(None);
        }
        let review = super::guard::whole_input_review(&output.segments, &track.id);
        report("whisper_saving", 0, 0)?;
        let candidate = context.transcription_result().finish(
            0,
            AnalysisInput {
                audio_manifest_hash: spec.input_hash,
                profile_snapshot: spec.profile_snapshot,
                config: json!({
                    "jobId":context.job_id(), "specHash":snapshot.spec_hash,
                    "retryOfJobId":snapshot.retry_of_job_id, "attempt":snapshot.attempt,
                    "transcriptionMode":WHISPER_WHOLE_MODE, "workerSha256":worker.sha256,
                    "backend":parameters.expected_backend, "resultSha256":output.sha256,
                    "device":parameters.preparation.as_ref().map(|p| &p.device),
                    "inputFrames":parameters.input_frames, "diarization":"pending",
                    "timelineAlignment":"unverified", "reviewRanges":review,
                    "completionStatus":if review.is_empty() { "complete" } else { "needs_review" },
                    "audioCoverage":{"mode":"known_runs", "runCount":1,
                        "missingRangeCount":0, "timeBase":"meeting"},
                }),
                speakers: vec![],
                segments: vec![],
                utterances: output
                    .segments
                    .into_iter()
                    .map(|segment| UtteranceInput {
                        track_id: track.id.clone(),
                        start_us: segment.start_us,
                        end_us: segment.end_us,
                        text: segment.text,
                        speaker_keys: vec![],
                        confidence: None,
                    })
                    .collect(),
            },
        )?;
        progress.clear();
        context.emit_job(context.snapshot()?);
        Ok(Some(candidate))
    })();
    if matches!(result, Ok(Some(_))) {
        return result;
    }
    if cancelled() || !context.is_running()? {
        if context.stopping() && context.is_running()? {
            context.request_exit_pause()?;
        }
        if context.snapshot()?.state == "pausing" {
            context.emit_job(context.checkpoint(0, 0, json!({"restart":true}))?);
        }
        return Ok(None);
    }
    result
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod product_comparison;
#[cfg(test)]
mod tests;
