//! Local ASR execution through registered adapters. No shell, network, speaker inference or text
//! substitutions are involved. The scheduler owns input/output provenance.
pub(crate) mod asr;
pub(crate) mod commands;
mod continuous;
mod guard;
pub(crate) mod reazon_continuous;
mod recovery;
pub(crate) mod transducer;
pub(crate) use recovery::ReviewRange;
pub(crate) mod input;
pub(crate) mod vad;
#[cfg(test)]
pub(crate) mod wave;
pub(crate) mod whisper;
mod whisper_whole;
pub(crate) mod whisper_whole_job;
mod windowed_v4;
mod windows_acceleration;

pub(crate) use mon_contracts::ProcessingError;
#[cfg(test)]
use windowed_v4::collect_ignored_hotwords;
use windowed_v4::SavedRecognition;
#[cfg(test)]
pub(crate) use windowed_v4::{enqueue, RetryRequest, StartRequest};
pub(crate) use windowed_v4::{enqueue_with_stamp, RecognitionPolicy};

#[cfg(test)]
pub(crate) fn reference_is_repetitive(segments: &[whisper::Segment]) -> bool {
    !guard::reasons(segments, None).is_empty()
}

use crate::analysis_worker::{job_context::JobContext, runners::JobRunner};
use crate::storage::model_profiles::jobs::FixedModel;
#[cfg(test)]
use crate::storage::Storage;
use crate::storage::{JobSnapshot, NotificationCheck, NotificationOutput};

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn fixed_model(&self) -> FixedModel {
        FixedModel::Asr
    }

    fn notification_output(
        &self,
        check: NotificationCheck<'_>,
    ) -> Result<NotificationOutput, String> {
        check.analysis()
    }

    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        run(context).map(|_| ())
    }

    fn failure_code(&self, job: &JobSnapshot, error: &ProcessingError) -> &'static str {
        if error.is_quality_rejection() {
            "transcription_quality_failed"
        } else {
            job.kind.failure_code()
        }
    }
}

#[cfg(test)]
pub(crate) fn process(
    storage: &Storage,
    job_id: &str,
    stopping: &impl Fn() -> bool,
    progress: &impl Fn(JobSnapshot),
) -> Result<Option<String>, ProcessingError> {
    run(&JobContext::for_test(storage, job_id, stopping, progress)?)
}

fn run(context: &JobContext<'_>) -> Result<Option<String>, ProcessingError> {
    use crate::current_formats::{continuous_transcription, ContinuousMode};

    let (spec, checkpoint) = context.fixed_input()?;
    match continuous_transcription(&spec.parameters) {
        Some(ContinuousMode::WhisperWholeInput) => {
            whisper_whole_job::run(context, spec).map_err(Into::into)
        }
        Some(ContinuousMode::ReazonSpeechContinuousVad) => {
            if checkpoint.is_some_and(|data| data != serde_json::json!({"restart":true})) {
                return Err("連続 VAD の再試行情報が不正です".into());
            }
            reazon_continuous::run(context, spec).map_err(Into::into)
        }
        None => windowed_v4::run(context, spec, checkpoint),
    }
}
