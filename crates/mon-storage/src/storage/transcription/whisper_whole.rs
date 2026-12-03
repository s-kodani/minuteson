//! Saved whole-input transcription plans and publication validation.
use super::{KnownInput, RecordedAudioPlan};
use crate::current_formats::{CONTINUOUS_TRANSCRIPTION, WHISPER_WHOLE_MODE};
use crate::storage::{JobSnapshot, JobSpec};
use mon_models::engine::{
    asr::AsrConfig,
    resident::Snapshot,
    vad::VadOptions,
    whisper_whole::{
        deadline, Backend, Preparation, MAX_FRAMES, MAX_INFERENCE_SECONDS, MAX_OUTPUT,
    },
};
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::num::NonZeroU64;

pub(crate) const RATE: u64 = 16_000;
pub(crate) const POLICY_VERSION: u32 = 1;
pub(crate) const MAX_LOAD_SECONDS: u64 = 120;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Engine {
    pub(crate) executable: Fingerprint,
    pub(crate) model: Fingerprint,
    pub(crate) vad_model: Option<Fingerprint>,
    pub(crate) vad_options: Option<VadOptions>,
    pub(crate) threads: u32,
    pub(crate) use_gpu: bool,
}

impl Engine {
    // 管理モデルの既存の照合に使う。ワーカーが受け取るのは Request の各項目だけ。
    pub(crate) fn asr(&self) -> AsrConfig {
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
pub(crate) struct Parameters {
    pub(crate) schema_version: u32,
    pub(crate) mode: String,
    pub(crate) source: RecordedAudioPlan,
    pub(crate) known_input: KnownInput,
    pub(crate) engine: Engine,
    pub(crate) resident_runtime: Snapshot,
    pub(crate) expected_backend: Backend,
    pub(crate) input_frames: NonZeroU64,
    pub(crate) policy_version: u32,
    pub(crate) max_output_bytes: NonZeroU64,
    pub(crate) load_timeout_seconds: u64,
    pub(crate) inference_timeout_seconds: u64,
    pub(crate) optimization_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preparation: Option<Preparation>,
}

impl Parameters {
    pub(crate) fn decode(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())
    }

    pub(crate) fn from_spec(spec: &JobSpec) -> Result<Self, String> {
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
                        || deadline(preparation, frames)
                            != Some(parameters.inference_timeout_seconds)
                }
                None => {
                    parameters.policy_version != POLICY_VERSION
                        || (parameters.expected_backend != Backend::Cpu
                            && !parameters.engine.use_gpu)
                }
            }
            || parameters.max_output_bytes.get() > MAX_OUTPUT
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

pub(crate) fn whole_frames(
    source: &RecordedAudioPlan,
    known: &KnownInput,
) -> Result<NonZeroU64, String> {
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
        || frames > MAX_FRAMES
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
    job: &JobSnapshot,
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
            .is_some_and(mon_core::hash::is_sha256_hex)
    {
        return Err("Whisper 全体入力の結果と固定した実行条件が一致しません".into());
    }
    Ok(())
}
