//! One native diarization call over the shared meeting audio. Meeting-local
//! labels never identify a registered person without voice matching.
pub mod runtime;
// The feature extractor has its own fixed helper identity.
pub mod backend;
pub mod embedding;
pub mod known;
pub mod nemo;
use crate::job_context::JobContext;
use crate::storage::model_profiles::jobs::{self as managed, Execution};
pub mod sherpa;
pub mod timeline;

use crate::storage::{
    AnalysisInput, DiarizationInput, JobSnapshot, JobSpec, MinutesJobRequest, RecordedAudioPlan,
    SpeakerInput, SpeakerSegmentInput, Storage, UtteranceInput,
};
use serde::{Deserialize, Serialize};
use sherpa::{Segment, SherpaConfig};
use std::path::PathBuf;
use timeline::{Attribution, Timeline};

pub use mon_core::job::TrackSettings;

#[cfg(any(test, feature = "test-support"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StartRequest {
    pub input: MinutesJobRequest,
    pub executable_path: PathBuf,
    pub segmentation_model_path: PathBuf,
    pub embedding_model_path: PathBuf,
    pub runtime_library_paths: Vec<PathBuf>,
    pub threads: u32,
    pub profile: String,
    pub tracks: Vec<TrackSettings>,
    pub cluster_threshold_milli: u32,
    pub window_shift_milli: u32,
    pub min_duration_on_ms: u32,
    pub min_duration_off_ms: u32,
}

#[cfg(any(test, feature = "test-support"))]
impl StartRequest {
    pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
        if self.runtime_library_paths.len() > 16 {
            return Err("同梱ランタイムの指定が多すぎます".into());
        }
        let engine = SherpaConfig::capture(
            (!self.executable_path.as_os_str().is_empty())
                .then_some(self.executable_path.as_path()),
            [&self.segmentation_model_path, &self.embedding_model_path],
            &self
                .runtime_library_paths
                .iter()
                .map(|p| p.as_path())
                .collect::<Vec<_>>(),
            sherpa::SherpaSettings {
                threads: self.threads,
                cluster_threshold_milli: self.cluster_threshold_milli,
                window_shift_milli: self.window_shift_milli,
                min_duration_on_ms: self.min_duration_on_ms,
                min_duration_off_ms: self.min_duration_off_ms,
            },
            sherpa::CaptureMode::Transient,
            &|| false,
        )?;
        enqueue(storage, self.input, engine, &self.profile, self.tracks)
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RetryRequest {
    pub meeting_id: String,
    pub job_id: String,
    pub operation_id: String,
    pub expected_spec_hash: String,
}

#[cfg(any(test, feature = "test-support"))]
impl RetryRequest {
    pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
        let job = storage.get_job(&self.job_id)?;
        if job.meeting_id != self.meeting_id
            || job.spec_hash != self.expected_spec_hash
            || job.kind != "diarization"
            || !matches!(job.state.as_str(), "failed" | "cancelled")
            || job.attempt >= 1000
        {
            return Err("確認した失敗・取消済みの話者分離と固定条件が一致しません".into());
        }
        let (spec, raw) = storage.fixed_job_input(&job.id)?;
        retry_preflight(
            storage,
            &job,
            &spec,
            raw.as_ref(),
            &crate::test_support::never_cancelled,
        )?;
        storage.enqueue_retry_job(&job, &spec, raw.as_ref(), &self.operation_id)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn retry_preflight(
    storage: &Storage,
    job: &JobSnapshot,
    spec: &JobSpec,
    raw: Option<&serde_json::Value>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let context = JobContext::for_test(storage, &job.id, cancelled, &|_| {})?;
    let parameters = known::checked_parameters(&context, spec)?;
    let optimization =
        crate::processing_optimization::Scope::enter(parameters.optimization_version)?;
    let checkpoint = checked_checkpoint(job, raw.cloned())?;
    known::preflight(&context, spec, &parameters, cancelled)?;
    for output in &checkpoint.outputs {
        known::load_output(&context, spec, &parameters, output, cancelled)?;
    }
    if cancelled() {
        return Err("話者分離再試行の照合を中断しました".into());
    }
    managed::verify(
        &spec.profile_snapshot,
        Execution::Sherpa(&parameters.engine),
        cancelled,
    )?;
    optimization.finish(cancelled)
}

use crate::storage::diarization::plan::Parameters;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    outputs: Vec<UnitOutput>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct UnitOutput {
    index: usize,
    wav_asset_id: String,
    wav_hash: String,
    stdout_asset_id: String,
    stdout_hash: String,
    result_asset_id: String,
    result_hash: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ResultFile {
    schema_version: u32,
    origin_operation_id: String,
    input_analysis_id: String,
    input_hash: String,
    source_manifest_hash: String,
    track_id: String,
    track_start_us: i64,
    duration_us: i64,
    engine: SherpaConfig,
    num_speakers: Option<u32>,
    segments: Vec<Segment>,
    #[serde(default)]
    speaker_merges: Vec<sherpa::SpeakerMerge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<crate::storage::KnownRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matching: Option<known::Policy>,
    /// The device that produced the result, for backends that choose one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution: Option<nemo::Provenance>,
}

pub fn enqueue(
    storage: &Storage,
    request: MinutesJobRequest,
    engine: SherpaConfig,
    profile: &str,
    tracks: Vec<TrackSettings>,
) -> Result<JobSnapshot, String> {
    enqueue_source(storage, request, engine, profile, tracks, None)
}

pub fn enqueue_source(
    storage: &Storage,
    request: MinutesJobRequest,
    engine: SherpaConfig,
    profile: &str,
    tracks: Vec<TrackSettings>,
    transcription_job: Option<&str>,
) -> Result<JobSnapshot, String> {
    let (source, known) = storage.recorded_analysis_input(&request.meeting_id)?;
    #[cfg(any(test, feature = "test-support"))]
    let fixture_helper = engine
        .executable
        .as_ref()
        .unwrap_or(&engine.segmentation_model)
        .path
        .ancestors()
        .skip(1)
        .take(5)
        .map(|p| p.join("test-embedding-helper"))
        .find(|p| p.is_file());
    #[cfg(not(any(test, feature = "test-support")))]
    let fixture_helper: Option<PathBuf> = None;
    known::enqueue(
        storage,
        request,
        engine,
        profile,
        tracks,
        transcription_job,
        source,
        known.ok_or("保存区間がありません")?,
        fixture_helper.as_deref(),
    )
}
fn completion_after(
    storage: &Storage,
    meeting: &str,
    operation: &str,
) -> Result<Option<bool>, String> {
    if let Some(job) = storage
        .list_jobs(meeting)?
        .iter()
        .find(|j| j.operation_id == operation)
    {
        let (spec, _) = storage.fixed_job_input(&job.id)?;
        return spec.parameters["diarization"]
            .get("completionAfter")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| e.to_string());
    }
    Ok(Some(true))
}
fn attribution_policy(
    storage: &Storage,
    meeting: &str,
    operation: &str,
) -> Result<Option<String>, String> {
    if let Some(job) = storage
        .list_jobs(meeting)?
        .iter()
        .find(|j| j.operation_id == operation)
    {
        let (spec, _) = storage.fixed_job_input(&job.id)?;
        return spec.parameters["diarization"]
            .get("attributionPolicy")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| e.to_string());
    }
    Ok(Some("all_detected_v1".into()))
}
fn checked_checkpoint(
    job: &JobSnapshot,
    raw: Option<serde_json::Value>,
) -> Result<Checkpoint, String> {
    let checkpoint: Checkpoint = raw
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    if checkpoint.outputs.len() as i64 != job.completed_units
        || checkpoint
            .outputs
            .iter()
            .enumerate()
            .any(|(i, o)| i != o.index)
    {
        return Err("話者分離の完了位置と再開情報が一致しません".into());
    }
    Ok(checkpoint)
}
pub use known::run;

pub fn after_success(
    context: &JobContext<'_>,
    job: &JobSnapshot,
) -> Result<(), crate::analysis_worker::runners::FollowUpError> {
    use crate::analysis_worker::runners::FollowUpError;
    let result = context.diarization_result();
    if result.is_current(job.output_analysis_id.as_deref()) {
        context
            .schedule_diarization_follow_up()
            .map_err(|detail| FollowUpError {
                category: "speaker_completion",
                message: Some(format!("話者補完の開始を確認できません：{}", detail)),
                detail,
            })?;
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub fn process(
    storage: &Storage,
    job_id: &str,
    stopping: &impl Fn() -> bool,
    progress: &impl Fn(JobSnapshot),
) -> Result<Option<String>, String> {
    known::run(
        &JobContext::for_test(storage, job_id, stopping, progress)?,
        &|_| {},
    )
}
