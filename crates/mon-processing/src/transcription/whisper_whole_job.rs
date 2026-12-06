//! 固定版の Whisper ワーカーに会議 WAV 全体を渡し、確定した結果だけを保存する。

use super::asr::AsrConfig;
use super::continuous::{Attempt, Mode};
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use super::whisper_whole::Device;
use super::whisper_whole::{self, Backend, DeviceCheck, Progress, Request, ResultFile};
use crate::current_formats::{CONTINUOUS_TRANSCRIPTION, WHISPER_WHOLE_MODE};
use crate::job_context::JobContext;
use crate::local_engine::{resident::Snapshot, Fingerprint};
use crate::storage::model_profiles::jobs::{self as managed, Execution};
use crate::storage::{
    AnalysisInput, ExecutionProgress, JobSpec, KnownInput, RecordedAudioPlan, UtteranceInput,
};
use serde_json::{json, Value};
use std::cell::Cell;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use crate::storage::transcription::whisper_whole::{
    whole_frames, Engine, Parameters, MAX_LOAD_SECONDS,
};
#[cfg(test)]
use crate::storage::transcription::whisper_whole::{POLICY_VERSION, RATE};
#[cfg(test)]
use mon_models::engine::whisper_whole::MAX_INFERENCE_SECONDS;
use mon_models::engine::whisper_whole::{deadline, Preparation};

pub(super) mod admission;
#[cfg(any(test, feature = "test-support"))]
pub use admission::with_forced_v4;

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

#[cfg(test)]
mod tests;
