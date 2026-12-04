use super::JobContext;
use crate::storage::AnalysisInput;

pub struct TranscriptionResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub fn transcription_result(&'a self) -> TranscriptionResult<'a, 'job> {
        TranscriptionResult(self)
    }
}

impl TranscriptionResult<'_, '_> {
    pub fn finish(&self, completed_units: i64, input: AnalysisInput) -> Result<String, String> {
        self.0.storage.finish_transcription_candidate(
            self.0.meeting_id(),
            self.0.job_id(),
            completed_units,
            input,
        )
    }
}
