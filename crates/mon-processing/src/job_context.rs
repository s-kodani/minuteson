use crate::local_engine::resident;
use crate::storage::{Cancellation, ExecutionProgress, JobSnapshot, JobSpec, Storage};
use serde_json::Value;
use std::borrow::Cow;

/// 保存済みジョブと会議に結び付いた入力、成果物および進捗の操作。
pub struct JobContext<'a> {
    storage: &'a Storage,
    job_id: &'a str,
    meeting_id: Cow<'a, str>,
    stopping: &'a dyn Fn() -> bool,
    progress: &'a dyn Fn(JobSnapshot),
}

impl<'a> JobContext<'a> {
    pub fn new(
        storage: &'a Storage,
        job: &'a JobSnapshot,
        stopping: &'a dyn Fn() -> bool,
        progress: &'a dyn Fn(JobSnapshot),
    ) -> Self {
        Self {
            storage,
            job_id: &job.id,
            meeting_id: Cow::Borrowed(&job.meeting_id),
            stopping,
            progress,
        }
    }

    pub fn job_id(&self) -> &str {
        self.job_id
    }

    pub fn meeting_id(&self) -> &str {
        &self.meeting_id
    }

    pub fn stopping(&self) -> bool {
        (self.stopping)()
    }

    pub fn emit_job(&self, job: JobSnapshot) {
        (self.progress)(job);
    }

    pub fn snapshot(&self) -> Result<JobSnapshot, String> {
        self.storage.get_job(self.job_id)
    }
}

mod artifacts;
mod audio;
mod diarization;
mod generation;
mod speaker_completion;
mod speaker_features;
mod transcription;
mod voice;

impl<'a> JobContext<'a> {
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(
        storage: &'a Storage,
        job_id: &'a str,
        stopping: &'a dyn Fn() -> bool,
        progress: &'a dyn Fn(JobSnapshot),
    ) -> Result<Self, String> {
        Ok(Self {
            storage,
            job_id,
            meeting_id: storage.get_job(job_id)?.meeting_id.into(),
            stopping,
            progress,
        })
    }

    pub fn fixed_input(&self) -> Result<(JobSpec, Option<Value>), String> {
        self.storage.fixed_job_input(self.job_id)
    }

    pub fn initial_operation(&self) -> Result<String, String> {
        self.storage.fixed_job_initial_operation(self.job_id)
    }

    pub fn is_running(&self) -> Result<bool, String> {
        self.storage.job_is_running(self.job_id)
    }

    /// The cancellation callback of a job that is running.
    pub fn cancellation(&self) -> Cancellation<'_, impl Fn() -> bool + '_> {
        self.storage.job_cancellation(self.job_id, self.stopping)
    }

    pub fn request_exit_pause(&self) -> Result<JobSnapshot, String> {
        self.storage.request_job_pause(self.job_id, "exit")
    }

    pub fn checkpoint(
        &self,
        expected_completed_units: i64,
        completed_units: i64,
        checkpoint: Value,
    ) -> Result<JobSnapshot, String> {
        self.storage.save_job_checkpoint(
            self.job_id,
            expected_completed_units,
            completed_units,
            checkpoint,
        )
    }

    pub fn progress_scope(&self) -> ProgressScope<'_> {
        let scope = ProgressScope {
            storage: self.storage,
            job_id: self.job_id,
        };
        scope.clear();
        scope
    }
}

pub struct ProgressScope<'a> {
    storage: &'a Storage,
    job_id: &'a str,
}

impl ProgressScope<'_> {
    pub fn update(&self, value: ExecutionProgress) -> Result<JobSnapshot, String> {
        self.storage.set_completion_progress(self.job_id, value)
    }

    pub fn clear(&self) {
        self.storage.clear_completion_progress(self.job_id);
    }
}

impl Drop for ProgressScope<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

impl JobContext<'_> {
    pub fn enter_resident_runtime(
        &self,
        runtime: Option<&resident::Snapshot>,
    ) -> Result<resident::Scope, String> {
        resident::Scope::enter(self.storage.root(), runtime)
    }

    pub fn resolve_worker(
        &self,
        runtime: &resident::Snapshot,
    ) -> Result<crate::local_engine::Fingerprint, String> {
        resident::resolve(runtime, self.storage.root())
    }

    pub fn schedule_diarization_follow_up(&self) -> Result<(), String> {
        self.storage.drain_post_analysis(&|| false)
    }
}
