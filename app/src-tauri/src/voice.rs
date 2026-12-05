pub(crate) mod commands;
#[cfg(test)]
pub(crate) use mon_core::media::voice_identity::encode;
#[cfg(all(test, windows))]
pub(crate) use mon_processing::voice::normalize;
pub(crate) use mon_processing::voice::{retry, start};

use crate::analysis_worker::{
    job_context::JobContext,
    runners::{FollowUpError, JobRunner},
};
use crate::storage::JobSnapshot;
use mon_contracts::ProcessingError;

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        mon_processing::voice::run(context)
            .map(|_| ())
            .map_err(ProcessingError::from)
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
