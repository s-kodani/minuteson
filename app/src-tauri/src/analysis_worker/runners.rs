use super::job_context::JobContext;
use crate::storage::{JobKind, JobSnapshot};
use mon_contracts::ProcessingError;
pub(crate) use mon_processing::analysis_worker::runners::{after_success, FollowUpError};

pub(crate) trait JobRunner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError>;

    fn after_success(
        &self,
        _context: &JobContext<'_>,
        _job: &JobSnapshot,
    ) -> Result<(), FollowUpError> {
        Ok(())
    }

    fn failure_code(&self, job: &JobSnapshot, _error: &ProcessingError) -> &'static str {
        job.kind.failure_code()
    }
}

pub(crate) fn get(kind: JobKind) -> &'static dyn JobRunner {
    match kind {
        JobKind::Transcription => &crate::transcription::Runner,
        JobKind::Diarization => &crate::diarization::Runner,
        JobKind::MinutesGeneration => &crate::generation::Runner,
        JobKind::VoiceRegistration | JobKind::VoiceMatching => &crate::voice::Runner,
        JobKind::SpeakerCompletion => &crate::speaker_completion::Runner,
    }
}
