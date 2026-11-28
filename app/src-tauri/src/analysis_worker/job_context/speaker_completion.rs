use super::JobContext;
use crate::{
    speaker_completion::{Decision, Plan},
    storage::{JobSnapshot, JobSpec},
};

pub(crate) struct CompletionInputs<'a, 'job>(&'a JobContext<'job>);
pub(crate) struct CompletionResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn completion_inputs(&'a self) -> CompletionInputs<'a, 'job> {
        CompletionInputs(self)
    }

    pub(crate) fn completion_result(&'a self) -> CompletionResult<'a, 'job> {
        CompletionResult(self)
    }
}

impl CompletionInputs<'_, '_> {
    pub(crate) fn check_plan(&self, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
        self.0.storage.check_completion_plan(spec, plan)
    }
}

impl CompletionResult<'_, '_> {
    pub(crate) fn finish(
        &self,
        spec: &JobSpec,
        plan: &Plan,
        decisions: &[Decision],
    ) -> Result<JobSnapshot, String> {
        self.0
            .storage
            .publish_completion_result(spec, plan, decisions, self.0.job_id())
    }

    pub(crate) fn drain_follow_up(&self) -> Result<(), String> {
        self.0.storage.drain_post_analysis(&|| self.0.stopping())
    }
}
