use super::JobContext;
use crate::storage::{AnalysisInput, VocabularySnapshot};
use mon_contracts::IgnoredHotword;

pub(crate) struct TranscriptionInputs<'a, 'job>(&'a JobContext<'job>);
pub(crate) struct TranscriptionResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn transcription_inputs(&'a self) -> TranscriptionInputs<'a, 'job> {
        TranscriptionInputs(self)
    }

    pub(crate) fn transcription_result(&'a self) -> TranscriptionResult<'a, 'job> {
        TranscriptionResult(self)
    }
}

impl TranscriptionInputs<'_, '_> {
    pub(crate) fn verify_vocabulary(&self, snapshot: &VocabularySnapshot) -> Result<(), String> {
        self.0
            .storage
            .verify_vocabulary_snapshot(self.0.meeting_id(), self.0.job_id(), snapshot)
    }
}

impl TranscriptionResult<'_, '_> {
    pub(crate) fn finish(
        &self,
        completed_units: i64,
        input: AnalysisInput,
        ignored_hotwords: &[IgnoredHotword],
    ) -> Result<String, String> {
        self.0.storage.finish_transcription_candidate(
            self.0.meeting_id(),
            self.0.job_id(),
            completed_units,
            input,
            ignored_hotwords,
        )
    }
}
