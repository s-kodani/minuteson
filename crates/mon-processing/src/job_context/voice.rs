use super::JobContext;
use crate::storage::{voice::Plan, JobSnapshot, JobSpec};

use mon_core::media::voice_identity::Window;

pub struct VoiceInputs<'a, 'job>(&'a JobContext<'job>);
pub struct VoiceResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub fn voice_inputs(&'a self) -> VoiceInputs<'a, 'job> {
        VoiceInputs(self)
    }

    pub fn voice_result(&'a self) -> VoiceResult<'a, 'job> {
        VoiceResult(self)
    }
}

impl VoiceInputs<'_, '_> {
    pub fn check_plan(&self, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
        self.0.storage.check_voice_plan(spec, plan)
    }
}

impl VoiceResult<'_, '_> {
    pub fn finish(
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
