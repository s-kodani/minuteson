//! Desktop adapter for a persisted processing job.
use crate::local_engine::resident;
use crate::storage::{JobSnapshot, Storage};
use mon_processing::job_context::JobContext as ProcessingContext;
use serde::Serialize;
use std::ops::Deref;
use tauri::{AppHandle, Emitter};

pub(crate) struct JobContext<'a> {
    processing: ProcessingContext<'a>,
    storage: &'a Storage,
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
            storage,
            app: Some(app),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        storage: &'a Storage,
        job_id: &'a str,
        stopping: &'a dyn Fn() -> bool,
        progress: &'a dyn Fn(JobSnapshot),
    ) -> Result<Self, String> {
        Ok(Self {
            processing: ProcessingContext::for_test(storage, job_id, stopping, progress)?,
            storage,
            app: None,
        })
    }

    pub(crate) fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Some(app) = self.app {
            let _ = app.emit(event, payload);
        }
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

    pub(crate) fn schedule_diarization_follow_up(&self) -> Result<(), String> {
        crate::speaker_completion::after_analysis(self.storage, self.meeting_id())
    }
}

mod speaker_features;
