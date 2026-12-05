//! Desktop IPC and integration tests for local ASR.
pub(crate) mod commands;
#[cfg(test)]
mod recovery {
    mod tests;
}
#[cfg(all(test, any(windows, target_os = "macos")))]
mod whisper_whole_job {
    mod product_comparison;
}

use crate::analysis_worker::{job_context::JobContext, runners::JobRunner};
use crate::storage::JobSnapshot;
use mon_contracts::ProcessingError;
#[cfg(all(test, any(windows, target_os = "macos")))]
pub(crate) use mon_processing::transcription::enqueue_cancellable;
#[cfg(all(test, windows))]
pub(crate) use mon_processing::transcription::whisper;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use mon_processing::transcription::StartRequest;
pub(crate) use mon_processing::transcription::{asr, vad};
#[cfg(test)]
pub(crate) use mon_processing::transcription::{process, wave};

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        mon_processing::transcription::run(context).map(|_| ())
    }

    fn failure_code(&self, job: &JobSnapshot, error: &ProcessingError) -> &'static str {
        if error.is_quality_rejection() {
            "transcription_quality_failed"
        } else {
            job.kind.failure_code()
        }
    }
}
