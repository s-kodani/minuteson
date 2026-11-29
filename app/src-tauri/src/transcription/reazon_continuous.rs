//! 試行単位の ReazonSpeech 連続 VAD。
use super::{
    asr::{self, AsrConfig},
    continuous::{Attempt, Event, Mode, Progress},
    transducer,
    vad::VadOptions,
};
use crate::{
    analysis_worker::job_context::JobContext,
    current_formats::{CONTINUOUS_TRANSCRIPTION, REAZON_CONTINUOUS_MODE},
    local_engine::{resident::Snapshot, OwnedCommand, StableFile},
    storage::{
        model_profiles::jobs::{self as managed, Execution},
        AnalysisInput, ExecutionProgress, JobSpec, KnownInput, RecordedAudioPlan, UtteranceInput,
        VocabularySnapshot,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cell::Cell,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read},
    num::NonZeroU64,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

const RATE: u64 = 16_000;
const MAX_FRAMES: u64 = ((i32::MAX as u64 - RATE) / 512) * 512;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE: u64 = 1024 * 1024;
const MAX_UTTERANCES: usize = 100_000;
const DECODE_SECONDS: u64 = 15;
const SILERO_SHA: &str = "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6";
const CAPABILITY: &str = "continuous_vad_v1";

pub(super) fn certified(
    engine: &AsrConfig,
    runtime: &Snapshot,
    package: Option<&managed::Snapshot>,
) -> bool {
    if !runtime.continuous_vad {
        return false;
    }
    let (Some(backend), Some(package)) = (&engine.backend, package) else {
        return false;
    };
    let library = backend.files.get("library");
    let library_matches = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        package.has_file(
            "lib/libonnxruntime.dylib",
            "3567d114f7299d559993e536d605a6f46d7bc9d2542004accc80ee9bf5457f0b",
        ) && library.is_some_and(|file| {
            file.sha256 == "ae729669633008692c670d4e4c942db7ea5bdc38abc2f479516062d48849e9d1"
        })
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        !engine.use_gpu
            && runtime.validate().is_ok()
            && runtime
                .windows_continuous_vad_libraries
                .as_ref()
                .is_some_and(|libraries| {
                    library.is_some_and(|file| {
                        libraries.get("lib/sherpa-onnx-c-api.dll") == Some(&file.sha256)
                    }) && libraries
                        .iter()
                        .all(|(name, hash)| package.has_file(name, hash))
                })
    } else {
        false
    };
    backend.id == asr::TRANSDUCER
        && library_matches
        && engine.model.sha256 == "2c7bd08a8a99f9ddd0d9e458456577b1f6279214e51426f114f9eced44c54e1d"
        && [
            (
                "decoder",
                "58b18211ae06265466bfa17172dab574df94f76c8bcb61a3640c28ba860e4124",
            ),
            (
                "joiner",
                "49cc7ea1d3d35a40a27442db5e89996da64bf0e683a903dce76e99e57a12e4de",
            ),
            (
                "tokens",
                "2c3ac659818a48a0c04010e0593bbc4d7c8a24a054340b01131499c05fd52def",
            ),
        ]
        .iter()
        .all(|(slot, hash)| {
            backend
                .files
                .get(*slot)
                .is_some_and(|file| file.sha256 == *hash)
        })
        && engine
            .vad_model
            .as_ref()
            .is_none_or(|model| model.sha256 == SILERO_SHA)
}

fn required_vad(engine: &AsrConfig) -> Result<VadOptions, String> {
    let vad = engine.vad_options.unwrap_or_default();
    if !vad.enabled {
        return Err(
            "ReazonSpeech の連続処理には VAD が必要です。設定で VAD を有効にしてください".into(),
        );
    }
    if engine.vad_model.is_none() {
        return Err(
            "ReazonSpeech の Silero VAD モデルがありません。モデルを準備してください".into(),
        );
    }
    Ok(vad)
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[test]
fn windows_continuous_vad_requires_the_certified_model_and_runtime() {
    use crate::model_inspection::Target;

    let (package, engine) = managed::asr_test_fixture(0, Target::WindowsX86_64);
    let mut runtime: Snapshot = serde_json::from_value(json!({
        "protocol": 1,
        "engine": "asr-transducer",
        "name": "mon-transducer-worker.exe",
        "bytes": 1,
        "sha256": "a".repeat(64)
    }))
    .unwrap();
    assert!(!certified(&engine, &runtime, Some(&package)));
    runtime.continuous_vad = true;
    let libraries = [
        "lib/sherpa-onnx-c-api.dll",
        "lib/onnxruntime.dll",
        "lib/onnxruntime_providers_shared.dll",
    ];
    runtime.windows_continuous_vad_libraries = Some(
        libraries
            .into_iter()
            .map(|name| {
                let bytes = serde_json::to_vec(&name).unwrap();
                (name.to_string(), mon_core::hash::sha256_hex(&bytes))
            })
            .collect(),
    );
    assert!(certified(&engine, &runtime, Some(&package)));

    let (fp32_package, fp32_engine) = managed::asr_test_fixture(1, Target::WindowsX86_64);
    assert!(!certified(&fp32_engine, &runtime, Some(&fp32_package)));

    runtime
        .windows_continuous_vad_libraries
        .as_mut()
        .unwrap()
        .insert("lib/onnxruntime.dll".into(), "b".repeat(64));
    assert!(!certified(&engine, &runtime, Some(&package)));
}

pub(crate) type Runs = Vec<(u64, u64)>;

pub(crate) fn runs(source: &RecordedAudioPlan, known: &KnownInput) -> Result<Runs, String> {
    known.validate(source)?;
    let [track] = source.tracks.as_slice() else {
        return Err("文字起こしに共通会議音声が必要です".into());
    };
    let frames = track.total_frames()?;
    if track.kind != "processed" || track.sample_rate != RATE as u32 || track.start_us != 0 {
        return Err("文字起こし用 WAV の形式が一致しません".into());
    }
    if frames > MAX_FRAMES {
        return Err(
            "連続 VAD の入力上限（約37時間16分）を超えています。会議音声を分けてください".into(),
        );
    }
    let mut runs = Vec::new();
    let mut first = 0;
    for gap in known.gaps.iter().filter(|gap| !gap.recovered) {
        // フレームの一部でも保存済みの欠損に入る場合は除く。
        let from = (gap.start_us as u64 * RATE / 1_000_000).min(frames);
        let to = (gap.end_us as u64 * RATE).div_ceil(1_000_000).min(frames);
        if first < from {
            runs.push((first, from));
        }
        first = first.max(to);
    }
    if first < frames {
        runs.push((first, frames));
    }
    if runs.is_empty() {
        return Err("文字起こしできる保存済み音声がありません".into());
    }
    Ok(runs)
}

pub(super) fn parameters(
    source: RecordedAudioPlan,
    known_input: KnownInput,
    engine: AsrConfig,
    resident_runtime: Snapshot,
    vocabulary: VocabularySnapshot,
    optimization_version: Option<u32>,
) -> Result<serde_json::Value, String> {
    required_vad(&engine)?;
    runs(&source, &known_input)?;
    serde_json::to_value(Parameters {
        schema_version: CONTINUOUS_TRANSCRIPTION,
        mode: REAZON_CONTINUOUS_MODE.into(),
        decode_seconds: DECODE_SECONDS,
        source,
        known_input,
        engine,
        resident_runtime,
        vocabulary,
        optimization_version,
    })
    .map_err(|error| error.to_string())
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Parameters {
    schema_version: u32,
    mode: String,
    decode_seconds: u64,
    source: RecordedAudioPlan,
    known_input: KnownInput,
    engine: AsrConfig,
    resident_runtime: Snapshot,
    vocabulary: VocabularySnapshot,
    optimization_version: Option<u32>,
}

pub(super) fn run(context: &JobContext<'_>, spec: JobSpec) -> Result<Option<String>, String> {
    let parameters: Parameters =
        serde_json::from_value(spec.parameters).map_err(|e| e.to_string())?;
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
        let Parameters {
            source,
            known_input,
            engine,
            resident_runtime,
            vocabulary,
            decode_seconds,
            optimization_version,
            ..
        } = parameters;
        let package = managed::read(&spec.profile_snapshot)?;
        if !certified(&engine, &resident_runtime, package.as_ref())
            || decode_seconds != DECODE_SECONDS
            || spec.input_hash != source.manifest_hash
            || spec.total_units.is_some()
            || snapshot.completed_units != 0
            || engine.prompt != vocabulary.actual_prompt
            || vocabulary.method != asr::adapter(&engine)?.descriptor().vocabulary_method
        {
            return Err("連続 VAD の固定条件が一致しません".into());
        }
        required_vad(&engine)?;
        resident_runtime.accepts("asr-transducer")?;
        let optimization = crate::processing_optimization::Scope::enter(optimization_version)?;
        let verify_source = || {
            if context.audio().recorded_input()? != (source.clone(), Some(known_input.clone())) {
                return Err("固定した録音入力・欠損が変更されています".into());
            }
            Ok::<(), String>(())
        };
        context.emit_job(progress.update(ExecutionProgress {
            phase: "preparing".into(),
            completed: 0,
            total: 1,
            phase_completed: 0,
            phase_total: 0,
        })?);
        context
            .transcription_inputs()
            .verify_vocabulary(&vocabulary)?;
        engine.verify(&cancelled)?;
        managed::verify(&spec.profile_snapshot, Execution::Asr(&engine), &cancelled)?;
        verify_source()?;
        if context.audio().verify_retained(&cancelled)? != source {
            return Err("固定した会議音声が変更されています".into());
        }
        let ranges = runs(&source, &known_input)?;
        let frames = ranges.iter().map(|&(a, b)| b - a).sum::<u64>();
        let track = &source.tracks[0];
        context.audio().prepare_track(track, &cancelled)?;
        let wave = context.audio().mix_path(track)?;
        let proof = super::input::Input::new(&wave, 0, track.total_frames()?, &cancelled)?;
        let [asset] = track.chunks.as_slice() else {
            return Err("固定した会議 WAV がありません".into());
        };
        if proof.proof.path != wave
            || proof.proof.sha256 != asset.hash
            || proof.proof.size != asset.size as u64
        {
            return Err("文字起こしに使う会議音声が固定した入力と一致しません".into());
        }
        let worker = context.resolve_worker(&resident_runtime)?;
        let attempt = Attempt::new(
            Mode::ReazonSpeechContinuousVad,
            NonZeroU64::new(frames).ok_or("処理対象フレームがありません")?,
            NonZeroU64::new(MAX_BYTES).unwrap(),
        );
        let stage = context.artifacts().attempt_directory(&attempt.id)?;
        progress.clear();
        let mut last_notice = None::<Instant>;
        let output = worker::run(
            &engine,
            &worker,
            &proof,
            stage.path(),
            &ranges,
            attempt,
            decode_seconds,
            &cancelled,
            |input, utterances| {
                if input != frames
                    && last_notice.is_some_and(|time| time.elapsed() < Duration::from_millis(200))
                {
                    return Ok(());
                }
                context.emit_job(progress.update(ExecutionProgress {
                    phase: "reazon_continuous".into(),
                    completed: input as usize,
                    total: frames as usize,
                    phase_completed: utterances as usize,
                    phase_total: frames as usize,
                })?);
                last_notice = Some(Instant::now());
                Ok(())
            },
        )?;
        let Some(output) = output else {
            return Ok(None);
        };
        stage.close().map_err(|e| e.to_string())?;
        verify_source()?;
        engine.verify(&cancelled)?;
        managed::verify(&spec.profile_snapshot, Execution::Asr(&engine), &cancelled)?;
        optimization.finish(&cancelled)?;
        if cancelled() || !context.is_running()? {
            return Ok(None);
        }
        let config = json!({
            "jobId": context.job_id(), "specHash": snapshot.spec_hash,
            "retryOfJobId": snapshot.retry_of_job_id, "attempt": snapshot.attempt,
            "transcriptionMode": REAZON_CONTINUOUS_MODE, "workerSha256": worker.sha256,
            "decodeLimitFrames": decode_seconds*RATE, "diarization": "pending",
            "timelineAlignment":"unverified", "vocabulary": vocabulary,
            "reviewRanges": [], "completionStatus": "complete",
            "audioCoverage": {"mode":"known_runs", "runCount":ranges.len(),
                "missingRangeCount":known_input.gaps.iter().filter(|gap| !gap.recovered).count(),
                "timeBase":"meeting"},
        });
        let candidate = context.transcription_result().finish(
            0,
            AnalysisInput {
                audio_manifest_hash: spec.input_hash,
                profile_snapshot: spec.profile_snapshot,
                config,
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
            &output.ignored,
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

mod worker;
