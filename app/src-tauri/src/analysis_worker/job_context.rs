//! Desktop adapter for a persisted processing job.
use crate::storage::{JobSnapshot, Storage};
use mon_processing::job_context::JobContext as ProcessingContext;
use serde::Serialize;
use std::ops::Deref;
use tauri::{AppHandle, Emitter};

pub(crate) struct JobContext<'a> {
    processing: ProcessingContext<'a>,
    app: Option<&'a AppHandle>,
}

impl<'a> Deref for JobContext<'a> {
    type Target = ProcessingContext<'a>;

    fn deref(&self) -> &Self::Target {
        &self.processing
    }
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
            processing: ProcessingContext::new(storage, job, stopping, progress),
            app: Some(app),
        }
    }

    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(dead_code)]
    #[cfg(test)]
    pub(crate) fn for_test(
        storage: &'a Storage,
        job_id: &'a str,
        stopping: &'a dyn Fn() -> bool,
        progress: &'a dyn Fn(JobSnapshot),
    ) -> Result<Self, String> {
        Ok(Self {
            processing: ProcessingContext::for_test(storage, job_id, stopping, progress)?,
            app: None,
        })
    }

    pub(crate) fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Some(app) = self.app {
            let _ = app.emit(event, payload);
        }
    }
}
