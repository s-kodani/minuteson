use super::job_context::JobContext;
use crate::storage::model_profiles::jobs::FixedModel;
use crate::storage::{JobKind, JobSnapshot, NotificationCheck, NotificationOutput};
use mon_contracts::{JobState, ProcessingError};

pub(crate) trait JobRunner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError>;

    fn fixed_model(&self) -> FixedModel;

    fn notification_output(
        &self,
        check: NotificationCheck<'_>,
    ) -> Result<NotificationOutput, String>;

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

pub(crate) struct FollowUpError {
    pub(crate) category: &'static str,
    pub(crate) detail: String,
    pub(crate) message: Option<String>,
}

pub(super) fn after_success(
    result: &Result<(), ProcessingError>,
    reload: impl FnOnce() -> Result<JobSnapshot, String>,
    follow_up: impl FnOnce(&JobSnapshot) -> Result<(), FollowUpError>,
    report: impl FnOnce(FollowUpError),
) {
    if result.is_err() {
        return;
    }
    if let Some(job) = reload().ok().filter(|job| job.state == JobState::Succeeded) {
        if let Err(error) = follow_up(&job) {
            report(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn snapshot(kind: JobKind, state: JobState) -> JobSnapshot {
        JobSnapshot {
            whisper_whole_input: false,
            id: "job".into(),
            meeting_id: "meeting".into(),
            kind,
            state,
            operation_id: "operation".into(),
            input_hash: String::new(),
            spec_hash: String::new(),
            completed_units: 0,
            total_units: None,
            execution_progress: None,
            error_code: None,
            created_at: 0,
            updated_at: 0,
            output_analysis_id: None,
            pause_reason: None,
            retry_of_job_id: None,
            attempt: 1,
        }
    }

    #[test]
    fn success_hook_requires_a_successful_run_and_a_reloaded_succeeded_job() {
        for &kind in JobKind::ALL {
            for &state in JobState::ALL {
                let job = snapshot(kind, state);
                let called = Cell::new(false);
                after_success(
                    &Ok(()),
                    || Ok(job.clone()),
                    |current| {
                        assert_eq!(current, &job);
                        called.set(true);
                        Ok(())
                    },
                    |_| panic!("成功後処理のエラーを報告した"),
                );
                assert_eq!(
                    called.get(),
                    state == JobState::Succeeded,
                    "{kind}: {state}"
                );
            }
        }
        after_success(
            &Ok(()),
            || Err("読取失敗".into()),
            |_| panic!("成功後処理を実行した"),
            |_| panic!("成功後処理のエラーを報告した"),
        );
        after_success(
            &Err(ProcessingError::from("実行失敗".to_string())),
            || panic!("実行失敗後に成功確認した"),
            |_| panic!("成功後処理を実行した"),
            |_| panic!("成功後処理のエラーを報告した"),
        );
    }

    #[test]
    fn follow_up_failure_reports_without_failing_the_completed_job() {
        let result = Ok(());
        let job = snapshot(JobKind::SpeakerCompletion, JobState::Succeeded);
        let reported = Cell::new(false);
        after_success(
            &result,
            || Ok(job.clone()),
            |_| {
                Err(FollowUpError {
                    category: "voice_matching",
                    detail: "保留処理の失敗".into(),
                    message: None,
                })
            },
            |error| {
                assert_eq!(error.category, "voice_matching");
                assert_eq!(error.detail, "保留処理の失敗");
                assert!(error.message.is_none());
                reported.set(true);
            },
        );
        assert!(reported.get());
        assert!(result.is_ok());
    }
}
