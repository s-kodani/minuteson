use crate::storage::{JobSnapshot, Storage};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// 実行中のジョブに固定した操作とイベント送出先。
pub(crate) struct JobContext<'a> {
    storage: &'a Storage,
    job_id: &'a str,
    meeting_id: &'a str,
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
            meeting_id: &job.meeting_id,
            stopping,
            progress,
            app: Some(app),
        }
    }

    pub(crate) fn job_id(&self) -> &str {
        self.job_id
    }

    pub(crate) fn meeting_id(&self) -> &str {
        self.meeting_id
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
