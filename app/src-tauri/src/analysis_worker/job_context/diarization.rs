use super::JobContext;
use crate::storage::{AnalysisInput, DiarizationInput};

pub(crate) struct DiarizationInputs<'a, 'job>(&'a JobContext<'job>);
pub(crate) struct DiarizationResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn diarization_inputs(&'a self) -> DiarizationInputs<'a, 'job> {
        DiarizationInputs(self)
    }

    pub(crate) fn diarization_result(&'a self) -> DiarizationResult<'a, 'job> {
        DiarizationResult(self)
    }
}

impl DiarizationInputs<'_, '_> {
    pub(crate) fn load(&self) -> Result<DiarizationInput, String> {
        self.0.storage.load_diarization_input(self.0.job_id())
    }
}

impl DiarizationResult<'_, '_> {
    pub(crate) fn finish(
        &self,
        completed_units: i64,
        input: AnalysisInput,
    ) -> Result<String, String> {
        self.0.storage.finish_diarization_candidate(
            self.0.meeting_id(),
            self.0.job_id(),
            completed_units,
            input,
        )
    }

    pub(crate) fn is_current(&self, output_analysis_id: Option<&str>) -> bool {
        self.0
            .storage
            .load_current_analysis(self.0.meeting_id())
            .ok()
            .flatten()
            .is_some_and(|version| Some(version.id.as_str()) == output_analysis_id)
    }

    pub(crate) fn schedule_follow_up(&self) -> Result<(), String> {
        crate::speaker_completion::after_analysis(self.0.storage, self.0.meeting_id())
    }
}
