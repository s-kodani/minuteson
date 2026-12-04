use super::JobContext;
use crate::storage::{
    speaker_completion::{Decision, Plan},
    JobSnapshot, JobSpec,
};

pub struct CompletionInputs<'a, 'job>(&'a JobContext<'job>);
pub struct CompletionResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub fn completion_inputs(&'a self) -> CompletionInputs<'a, 'job> {
        CompletionInputs(self)
    }

    pub fn completion_result(&'a self) -> CompletionResult<'a, 'job> {
        CompletionResult(self)
    }
}

impl CompletionInputs<'_, '_> {
    pub fn check_plan(&self, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
        self.0.storage.check_completion_plan(spec, plan)
    }
}

impl CompletionResult<'_, '_> {
    pub fn finish(
        &self,
        spec: &JobSpec,
        plan: &Plan,
        decisions: &[Decision],
    ) -> Result<JobSnapshot, String> {
        self.0
            .storage
            .publish_completion_result(spec, plan, decisions, self.0.job_id())
    }

    pub fn drain_follow_up(&self) -> Result<(), String> {
        self.0.storage.drain_post_analysis(&|| self.0.stopping())
    }
}
