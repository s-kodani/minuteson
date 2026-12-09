pub(crate) mod commands;
// Windows の結合テストだけが使う。
#[cfg(all(test, windows))]
pub(crate) use mon_processing::diarization::{embedding, process, sherpa};

use crate::analysis_worker::{
    job_context::JobContext,
    runners::{FollowUpError, JobRunner},
};
use crate::storage::JobSnapshot;
use mon_contracts::ProcessingError;

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        mon_processing::diarization::run(context, &|runtime| {
            context.emit("diarization-runtime-progress", runtime);
        })
        .map(|_| ())
        .map_err(ProcessingError::from)
    }

    fn after_success(
        &self,
        context: &JobContext<'_>,
        job: &JobSnapshot,
    ) -> Result<(), FollowUpError> {
        mon_processing::diarization::after_success(context, job)
    }
}
