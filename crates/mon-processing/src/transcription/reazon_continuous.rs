//! 試行単位の ReazonSpeech 連続 VAD。
use super::{
    asr::{self, AsrConfig},
    continuous::{Attempt, Event, Mode, Progress},
    transducer,
    vad::VadOptions,
};
use crate::{
    current_formats::{CONTINUOUS_TRANSCRIPTION, REAZON_CONTINUOUS_MODE},
    job_context::JobContext,
    local_engine::{resident::Snapshot, OwnedCommand, StableFile},
    storage::{
        model_profiles::jobs::{self as managed, Execution},
        AnalysisInput, ExecutionProgress, JobSpec, KnownInput, RecordedAudioPlan, UtteranceInput,
    },
};
use mon_core::char_times::TimeSource;
use mon_models::engine::asr::BuiltIn;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read},
    num::NonZeroU64,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE: u64 = 1024 * 1024;
const MAX_UTTERANCES: usize = 100_000;
// The longest audio of one utterance that the worker accepts. The most for a model is its
// default. Jobs saved by older versions have 15.
const DECODE_SECONDS: std::ops::RangeInclusive<u64> = 10..=30;
const SILERO_SHA: &str = "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6";
const CAPABILITY: &str = "continuous_vad_v1";

// The model files that the continuous VAD is certified for. Changing a model's
// version (for example SenseVoice Small 2024-07-17 to 2025-09-09) or the
// sherpa-onnx version changes these hashes together with `model-definitions.json`
// (regenerate the catalogs with `tools/mon_model_catalog.py`), the library hashes
// below and `model-license-policy.json`; the certification needs a new check on real
// models (`tests/check_transducer_segments.py` and the ignored real-model tests).
const REAZON_MODEL_SHA: &str = "2c7bd08a8a99f9ddd0d9e458456577b1f6279214e51426f114f9eced44c54e1d";
const REAZON_ASSET_SHAS: &[(&str, &str)] = &[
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
];
const SENSE_VOICE_MODEL_SHA: &str =
    "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51";
const SENSE_VOICE_ASSET_SHAS: &[(&str, &str)] = &[(
    "tokens",
    "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc",
)];
const HAAS_MODEL_SHA: &str = "1f086f52410f2e092adfa050ad37ed7c41e89e66dd2d8c82766bf4e65bc9a943";
const HAAS_ASSET_SHAS: &[(&str, &str)] = &[
    (
        "decoder",
        "3aa81854a68fc5f1080847b867bb0be7debf8e9000f5cf72a50c0a64138b5966",
    ),
    (
        "joiner",
        "08d88d2e9904e2e9ed6108452c6c80abdbbb6569d0642158b47f96fb75fdb927",
    ),
    (
        "tokens",
        "ec78b13c5d9f156cf0d5fdbd6b5aec5785680f319c92630c11d5d11b14b83a84",
    ),
];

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
    let Ok(built_in) = BuiltIn::lookup(&backend.id) else {
        return false;
    };
    let (model, assets): (&str, &[(&str, &str)]) = match built_in {
        BuiltIn::Transducer => (REAZON_MODEL_SHA, REAZON_ASSET_SHAS),
        BuiltIn::SenseVoice => (SENSE_VOICE_MODEL_SHA, SENSE_VOICE_ASSET_SHAS),
        BuiltIn::NemoTransducer => (HAAS_MODEL_SHA, HAAS_ASSET_SHAS),
    };
    library_matches
        && engine.model.sha256 == model
        && assets.iter().all(|(slot, hash)| {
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

/// The model name shown in messages about the continuous VAD.
pub(super) fn model_name(engine: &AsrConfig) -> &'static str {
    BuiltIn::for_config(engine)
        .unwrap_or(BuiltIn::Transducer)
        .name()
}

/// The model whose character times are saved.
fn time_source(engine: &AsrConfig) -> TimeSource {
    BuiltIn::for_config(engine)
        .unwrap_or(BuiltIn::Transducer)
        .time_source()
}

fn required_vad(engine: &AsrConfig) -> Result<VadOptions, String> {
    let vad = engine.vad_options.unwrap_or_default();
    let name = model_name(engine);
    if !vad.enabled {
        return Err(format!(
            "{name} の連続処理には VAD が必要です。設定で VAD を有効にしてください"
        ));
    }
    if engine.vad_model.is_none() {
        return Err(format!(
            "{name} の Silero VAD モデルがありません。モデルを準備してください"
        ));
    }
    Ok(vad)
}

/// The setting for the longest speech, up to the default of the model. Settings saved by
/// older versions can be from 1 to 120 s.
fn decode_seconds(vad: &VadOptions, default: &VadOptions) -> u64 {
    let seconds = vad.max_speech_duration_s.min(default.max_speech_duration_s);
    u64::from(seconds).max(*DECODE_SECONDS.start())
}

#[cfg(test)]
#[test]
fn each_model_has_its_own_name_and_time_correction() {
    for (id, name, source) in [
        (asr::TRANSDUCER, "ReazonSpeech", TimeSource::ReazonSpeech),
        (asr::SENSE_VOICE, "SenseVoice Small", TimeSource::SenseVoice),
        (asr::NEMO_TRANSDUCER, "Haas-ja-v1.5", TimeSource::Haas),
    ] {
        let proof = crate::local_engine::Fingerprint {
            path: "/model".into(),
            size: 1,
            sha256: "a".repeat(64),
        };
        let engine = AsrConfig {
            executable: None,
            model: proof,
            vad_model: None,
            vad_options: None,
            threads: 4,
            use_gpu: false,
            backend: Some(asr::BackendBinding {
                id: id.into(),
                files: Default::default(),
            }),
        };
        assert_eq!(model_name(&engine), name);
        assert_eq!(time_source(&engine), source, "{id}");
    }
}

#[cfg(test)]
#[test]
fn the_longest_speech_setting_is_the_decoder_limit() {
    for (id, longest) in [
        (asr::TRANSDUCER, 15),
        (asr::SENSE_VOICE, 30),
        (asr::NEMO_TRANSDUCER, 30),
    ] {
        let default = asr::find(id).unwrap().descriptor().default_vad;
        for (saved, used) in [(1, 10), (10, 10), (12, 12), (30, longest), (120, longest)] {
            let vad = VadOptions {
                max_speech_duration_s: saved,
                ..Default::default()
            };
            assert_eq!(decode_seconds(&vad, &default), used, "{id}");
            assert!(DECODE_SECONDS.contains(&used));
        }
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[test]
fn windows_continuous_vad_requires_the_certified_model_and_runtime() {
    use mon_models::package::Target;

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

    // Haas-ja-v1.5 is certified on its own hashes, not on those of the other transducer.
    let (haas_package, haas_engine) = managed::asr_test_fixture(3, Target::WindowsX86_64);
    assert!(certified(&haas_engine, &runtime, Some(&haas_package)));
    let mut changed = haas_engine.clone();
    changed.backend.as_mut().unwrap().id = asr::TRANSDUCER.into();
    assert!(!certified(&changed, &runtime, Some(&haas_package)));
    let mut changed = haas_engine.clone();
    changed.model.sha256 = engine.model.sha256.clone();
    assert!(!certified(&changed, &runtime, Some(&haas_package)));

    // SenseVoice Small runs through the same worker and is certified on its own hashes.
    let (voice_package, voice_engine) = managed::asr_test_fixture(2, Target::WindowsX86_64);
    assert!(certified(&voice_engine, &runtime, Some(&voice_package)));
    let mut changed = voice_engine.clone();
    changed.model.sha256 = "c".repeat(64);
    assert!(!certified(&changed, &runtime, Some(&voice_package)));
    let mut changed = voice_engine.clone();
    changed
        .backend
        .as_mut()
        .unwrap()
        .files
        .get_mut("tokens")
        .unwrap()
        .sha256 = "d".repeat(64);
    assert!(!certified(&changed, &runtime, Some(&voice_package)));

    runtime
        .windows_continuous_vad_libraries
        .as_mut()
        .unwrap()
        .insert("lib/onnxruntime.dll".into(), "b".repeat(64));
    assert!(!certified(&engine, &runtime, Some(&package)));
}

use crate::storage::transcription::continuous_runs::{runs, RATE};

pub(super) fn parameters(
    source: RecordedAudioPlan,
    known_input: KnownInput,
    engine: AsrConfig,
    resident_runtime: Snapshot,
    optimization_version: Option<u32>,
) -> Result<serde_json::Value, String> {
    let vad = required_vad(&engine)?;
    runs(&source, &known_input)?;
    serde_json::to_value(Parameters {
        schema_version: CONTINUOUS_TRANSCRIPTION,
        mode: REAZON_CONTINUOUS_MODE.into(),
        decode_seconds: decode_seconds(&vad, &asr::adapter(&engine)?.descriptor().default_vad),
        source,
        known_input,
        engine,
        resident_runtime,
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
    optimization_version: Option<u32>,
}

pub(super) fn run(context: &JobContext<'_>, spec: JobSpec) -> Result<Option<String>, String> {
    let parameters: Parameters = serde_json::from_value(
        crate::storage::schema_43::transcription_parameters(&spec.parameters)?,
    )
    .map_err(|e| e.to_string())?;
    let snapshot = context.snapshot()?;
    let progress = context.progress_scope();
    let cancellation = context.cancellation();
    let cancelled = || cancellation.requested();
    let result = (|| {
        let Parameters {
            source,
            known_input,
            engine,
            resident_runtime,
            decode_seconds,
            optimization_version,
            ..
        } = parameters;
        let package = managed::read(&spec.profile_snapshot)?;
        if !certified(&engine, &resident_runtime, package.as_ref())
            || !DECODE_SECONDS.contains(&decode_seconds)
            || spec.input_hash != source.manifest_hash
            || spec.total_units.is_some()
            || snapshot.completed_units != 0
        {
            return Err("連続 VAD の固定条件が一致しません".into());
        }
        required_vad(&engine)?;
        resident_runtime.accepts(crate::local_engine::resident::RequestKind::AsrTransducer)?;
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
            "timelineAlignment":"unverified",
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
                    .map(|(segment, char_times)| UtteranceInput {
                        track_id: track.id.clone(),
                        start_us: segment.start_us,
                        end_us: segment.end_us,
                        text: segment.text,
                        speaker_keys: vec![],
                        confidence: None,
                        char_times,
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

mod worker;
