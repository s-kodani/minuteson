use crate::local_engine::resident;
use crate::storage::{ExecutionProgress, JobSnapshot, JobSpec, Storage};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use tauri::{AppHandle, Emitter};

/// 実行中のジョブに固定した操作とイベント送出先。
pub(crate) struct JobContext<'a> {
    storage: &'a Storage,
    job_id: &'a str,
    meeting_id: Cow<'a, str>,
    stopping: &'a dyn Fn() -> bool,
    progress: &'a dyn Fn(JobSnapshot),
    app: Option<&'a AppHandle>,
}

impl<'a> JobContext<'a> {
    pub(super) fn new(
        storage: &'a Storage,
        job: &'a JobSnapshot,
        stopping: &'a dyn Fn() -> bool,
        progress: &'a dyn Fn(JobSnapshot),
        app: &'a AppHandle,
    ) -> Self {
        Self {
            storage,
            job_id: &job.id,
            meeting_id: Cow::Borrowed(&job.meeting_id),
            stopping,
            progress,
            app: Some(app),
        }
    }

    pub(crate) fn job_id(&self) -> &str {
        self.job_id
    }

    pub(crate) fn meeting_id(&self) -> &str {
        &self.meeting_id
    }

    pub(crate) fn stopping(&self) -> bool {
        (self.stopping)()
    }

    pub(crate) fn emit_job(&self, job: JobSnapshot) {
        (self.progress)(job);
    }

    pub(crate) fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Some(app) = self.app {
            let _ = app.emit(event, payload);
        }
    }

    pub(crate) fn snapshot(&self) -> Result<JobSnapshot, String> {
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
    #[cfg(test)]
    pub(crate) fn for_test(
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
            app: None,
        })
    }

    pub(crate) fn fixed_input(&self) -> Result<(JobSpec, Option<Value>), String> {
        self.storage.fixed_job_input(self.job_id)
    }

    pub(crate) fn initial_operation(&self) -> Result<String, String> {
        self.storage.fixed_job_initial_operation(self.job_id)
    }

    pub(crate) fn is_running(&self) -> Result<bool, String> {
        self.storage.job_is_running(self.job_id)
    }

    pub(crate) fn request_exit_pause(&self) -> Result<JobSnapshot, String> {
        self.storage.request_job_pause(self.job_id, "exit")
    }

    pub(crate) fn checkpoint(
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

    pub(crate) fn progress_scope(&self) -> ProgressScope<'_> {
        let scope = ProgressScope {
            storage: self.storage,
            job_id: self.job_id,
        };
        scope.clear();
        scope
    }

    pub(crate) fn enter_resident_runtime(
        &self,
        runtime: Option<&resident::Snapshot>,
    ) -> Result<resident::Scope, String> {
        resident::Scope::enter(self.storage.root(), runtime)
    }

    pub(crate) fn resolve_worker(
        &self,
        runtime: &resident::Snapshot,
    ) -> Result<crate::local_engine::Fingerprint, String> {
        resident::resolve(runtime, self.storage.root())
    }
}

pub(crate) struct ProgressScope<'a> {
    storage: &'a Storage,
    job_id: &'a str,
}

impl ProgressScope<'_> {
    pub(crate) fn update(&self, value: ExecutionProgress) -> Result<JobSnapshot, String> {
        self.storage.set_completion_progress(self.job_id, value)
    }

    pub(crate) fn clear(&self) {
        self.storage.clear_completion_progress(self.job_id);
    }
}

impl Drop for ProgressScope<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}
