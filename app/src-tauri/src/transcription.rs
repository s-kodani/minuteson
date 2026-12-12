//! Desktop IPC and integration tests for local ASR.
pub(crate) mod commands;

use crate::analysis_worker::{job_context::JobContext, runners::JobRunner};
use crate::storage::JobSnapshot;
use mon_contracts::ProcessingError;
#[cfg(test)]
pub(crate) use mon_processing::transcription::wave;
pub(crate) use mon_processing::transcription::{asr, vad};
// Only the Windows integration tests start a transcription job themselves.
#[cfg(all(test, windows))]
pub(crate) use mon_processing::transcription::process;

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
