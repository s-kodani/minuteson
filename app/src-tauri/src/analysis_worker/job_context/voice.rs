use super::JobContext;
use crate::{
    storage::{JobSnapshot, JobSpec},
    voice::{Plan, Window},
};

pub(crate) struct VoiceInputs<'a, 'job>(&'a JobContext<'job>);
pub(crate) struct VoiceResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn voice_inputs(&'a self) -> VoiceInputs<'a, 'job> {
        VoiceInputs(self)
    }

    pub(crate) fn voice_result(&'a self) -> VoiceResult<'a, 'job> {
        VoiceResult(self)
    }
}

impl VoiceInputs<'_, '_> {
    pub(crate) fn check_plan(&self, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
        self.0.storage.check_voice_plan(spec, plan)
    }
}

impl VoiceResult<'_, '_> {
    pub(crate) fn finish(
        &self,
        spec: &JobSpec,
        plan: &Plan,
        features: Vec<(Window, Vec<f32>)>,
    ) -> Result<JobSnapshot, String> {
        self.0
            .storage
            .publish_voice_result(spec, plan, features, self.0.job_id())
    }
}
