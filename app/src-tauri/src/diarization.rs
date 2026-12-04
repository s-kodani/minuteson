pub(crate) mod commands;
pub(crate) use mon_processing::diarization::{
    embedding, enqueue, enqueue_source, known, sherpa, TrackSettings,
};
#[cfg(test)]
pub(crate) use mon_processing::diarization::{process, RetryRequest, StartRequest};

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
