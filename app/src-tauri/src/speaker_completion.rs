pub(crate) mod commands;
pub(crate) use mon_processing::speaker_completion::{after_analysis, retry};

use crate::analysis_worker::{
    job_context::JobContext,
    runners::{FollowUpError, JobRunner},
};
use crate::storage::JobSnapshot;
use mon_contracts::ProcessingError;

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        mon_processing::speaker_completion::run(context)
            .map(|_| ())
            .map_err(ProcessingError::from)
    }

    fn after_success(
        &self,
        context: &JobContext<'_>,
        _job: &JobSnapshot,
    ) -> Result<(), FollowUpError> {
        mon_processing::speaker_completion::after_success(context, |meeting| {
            context.emit("analysis-version-changed", meeting);
        })
    }
}
