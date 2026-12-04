//! Meeting-independent voice identities. Embeddings never establish authentication.
use crate::analysis_worker::{
    job_context::JobContext,
    runners::{FollowUpError, JobRunner},
};
use crate::diarization::sherpa::SherpaConfig;
use crate::storage::{JobKind, JobSnapshot, Storage};
use mon_contracts::ProcessingError;
#[cfg(test)]
pub(crate) use mon_core::media::voice_identity::encode;
pub(crate) mod commands;

pub(crate) use crate::storage::voice::Plan;
pub(crate) use mon_core::media::voice_identity::{
    centroid, normalize, similarity, Window, EXTRACTOR,
};

pub(crate) fn engine(storage: &Storage) -> Result<SherpaConfig, String> {
    if !cfg!(any(target_os = "macos", windows)) {
        return Err("声の登録・照合は現在macOSのみ対応しています".into());
    }
    let preferences = storage.diarization_preferences()?;
    let e = preferences.payload.standard;
    if e.executable_path.is_empty()
        || e.embedding_model_path.is_empty()
        || e.segmentation_model_path.is_empty()
    {
        return Err("ローカルAI設定で標準プロファイルの話者分離モデルを準備してください".into());
    }
    let engine = e.capture(crate::diarization::sherpa::CaptureMode::Transient, &|| {
        false
    })?;
    engine.validate_settings(None)?;
    Ok(engine)
}

pub(crate) fn start(
    storage: &Storage,
    request: crate::storage::voice::Start,
) -> Result<JobSnapshot, String> {
    storage.start_voice(request, || prepare_execution(storage))
}

pub(crate) fn prepare_execution(
    storage: &Storage,
) -> Result<crate::storage::post_analysis::Execution, String> {
    let engine = engine(storage)?;
    let extractor = crate::diarization::embedding::ExtractorConfig::capture(
        &crate::diarization::known::helper_path()?,
        &engine,
    )?;
    let managed = storage.prepare_model_selection(
        "standard",
        crate::storage::model_profiles::jobs::Execution::Sherpa(&engine),
        &|| false,
    )?;
    let runtime = crate::local_engine::resident::prepare(storage.root(), "sherpa")?;
    Ok(crate::storage::post_analysis::Execution {
        engine,
        extractor,
        managed,
        runtime,
    })
}

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        run(context).map(|_| ()).map_err(ProcessingError::from)
    }

    fn after_success(
        &self,
        context: &JobContext<'_>,
        _job: &JobSnapshot,
    ) -> Result<(), FollowUpError> {
        context.emit("voice-identity-changed", context.meeting_id());
        Ok(())
    }
}

fn run(context: &JobContext<'_>) -> Result<Option<String>, String> {
    let (spec, _) = context.fixed_input()?;
    let plan: Plan =
        serde_json::from_value(spec.parameters["voice"].clone()).map_err(|e| e.to_string())?;
    if plan.schema_version != crate::current_formats::VOICE
        || !matches!(
            spec.kind,
            JobKind::VoiceRegistration | JobKind::VoiceMatching
        )
        || plan.windows.len() > 200
    {
        return Err("声の処理条件が不正です".into());
    }
    let cancelled =
        || context.stopping() || context.snapshot().map_or(true, |j| j.state != "running");
    let transient_progress = context.progress_scope();
    let speaker_count = plan
        .windows
        .iter()
        .map(|w| &w.speaker_id)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let total = plan.windows.len() + speaker_count + 1;
    let update = |phase: &str,
                  completed: usize,
                  phase_completed: usize,
                  phase_total: usize|
     -> Result<(), String> {
        context.emit_job(
            transient_progress.update(crate::storage::ExecutionProgress {
                phase: phase.into(),
                completed,
                total,
                phase_completed,
                phase_total,
            })?,
        );
        Ok(())
    };
    let result = (|| {
        update("preparing", 0, 0, 0)?;
        context.voice_inputs().check_plan(&spec, &plan)?;
        crate::storage::model_profiles::jobs::verify(
            &spec.profile_snapshot,
            crate::storage::model_profiles::jobs::Execution::Sherpa(&plan.engine),
            &cancelled,
        )?;
        let source = context.audio().recorded_input()?.0;
        let mut feature_session = context.speaker_features().session(
            &plan.engine,
            &plan.extractor,
            &source,
            plan.resident_runtime.as_ref(),
            crate::internal_logs::Context {
                category: if spec.kind == JobKind::VoiceRegistration {
                    "voice_registration"
                } else {
                    "voice_matching"
                }
                .into(),
                meeting_id: Some(spec.meeting_id.clone()),
                job_id: Some(context.job_id().into()),
                operation_id: Some(spec.operation_id.clone()),
            },
            &cancelled,
        )?;
        let temporary = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut features = Vec::new();
        for (i, window) in plan.windows.iter().enumerate() {
            if cancelled() {
                return Ok(None);
            }
            let dir = temporary.path().join(i.to_string());
            if let Some(vector) = feature_session.extract(window, &dir, &cancelled)? {
                features.push((window.clone(), normalize(&vector)?));
            }
            update("references", i + 1, i + 1, plan.windows.len())?;
        }
        feature_session.finish(&cancelled)?;
        context.voice_inputs().check_plan(&spec, &plan)?;
        plan.engine.verify(&cancelled)?;
        let job = context.voice_result().finish(&spec, &plan, features)?;
        context.emit_job(job);
        Ok(Some(spec.meeting_id.clone()))
    })();
    if context.snapshot()?.state == "succeeded" {
        return result;
    }
    if cancelled() {
        let job = context.snapshot()?;
        if matches!(job.state.as_str(), "running" | "pausing") {
            if job.state == "running" {
                context.request_exit_pause()?;
            }
            context.emit_job(context.checkpoint(
                job.completed_units,
                job.completed_units,
                serde_json::json!({"voiceResult":false}),
            )?);
        }
        return Ok(None);
    }
    result
}

pub(crate) fn retry(
    storage: &Storage,
    job_id: &str,
    operation: &str,
) -> Result<JobSnapshot, String> {
    let job = storage.get_job(job_id)?;
    let (spec, checkpoint) = storage.fixed_job_input(job_id)?;
    let plan: Plan =
        serde_json::from_value(spec.parameters["voice"].clone()).map_err(|e| e.to_string())?;
    storage.check_voice_plan(&spec, &plan)?;
    storage.enqueue_retry_job(&job, &spec, checkpoint.as_ref(), operation)
}
