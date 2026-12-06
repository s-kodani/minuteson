//! Reserves the shared admission for a data operation from the application's
//! observations, and returns the application to its other work on release.
use super::*;

pub(super) struct Admission {
    app: AppHandle,
    lease: Option<crate::analysis_worker::data_maintenance::DataMaintenanceLease>,
}
enum DeletionLane {
    Meeting,
    Model,
    Audio,
}

struct NoticeWait {
    app: AppHandle,
    id: String,
}
impl NoticeWait {
    fn new(app: &AppHandle, meeting: Option<&str>) -> Option<Self> {
        if !app
            .state::<AnalysisController>()
            .notice_storage_busy(meeting)
        {
            return None;
        }
        let id = Uuid::new_v4().to_string();
        let _ = app.emit(
            "deletion-notice-wait",
            serde_json::json!({"id":id,"waiting":true}),
        );
        Some(Self {
            app: app.clone(),
            id,
        })
    }
}
impl Drop for NoticeWait {
    fn drop(&mut self) {
        let _ = self.app.emit(
            "deletion-notice-wait",
            serde_json::json!({"id":self.id,"waiting":false}),
        );
    }
}

impl Admission {
    pub(super) fn acquire_meeting_deletion(
        app: &AppHandle,
        meeting: &str,
        operation: Option<&str>,
    ) -> Result<Self, String> {
        // Cold recovery deliberately keeps the legacy global fence.
        if app.state::<Storage>().deletion_resume_restart_required() {
            return Self::acquire_deletion(app, operation);
        }
        let recording = app.state::<crate::session::SessionStore>().snapshot();
        if recording.is_active()
            && (recording.meeting_id.is_none() || recording.meeting_id.as_deref() == Some(meeting))
        {
            return Err("この会議の録音・音声保存が完了していません。録音画面で停止完了後に削除してください".into());
        }
        deletion::authorize_review(&app.state::<Storage>(), operation)?;
        let _waiting = NoticeWait::new(app, Some(meeting));
        let lease = match app
            .state::<AnalysisController>()
            .begin_meeting_deletion(&app.state::<Storage>(), meeting)
        {
            Ok(lease) => lease,
            Err(error) => {
                return Err(error);
            }
        };
        let admission = Self {
            app: app.clone(),
            lease: Some(lease),
        };
        app.state::<crate::input_status::archived::ArchivedInputs>()
            .evict(Some(meeting))?;
        Ok(admission)
    }
    pub(super) fn acquire(app: &AppHandle) -> Result<Self, String> {
        app.state::<Storage>().require_global_data_writable()?;
        Self::acquire_worker(app, None, DeletionLane::Meeting)
    }
    #[cfg(any(unix, windows))]
    pub(super) fn acquire_deletion(
        app: &AppHandle,
        operation: Option<&str>,
    ) -> Result<Self, String> {
        deletion::authorize_review(&app.state::<Storage>(), operation)?;
        Self::acquire_worker(app, operation, DeletionLane::Meeting)
    }
    #[cfg(any(unix, windows))]
    pub(super) fn acquire_model_deletion(
        app: &AppHandle,
        operation: Option<&str>,
    ) -> Result<Self, String> {
        app.state::<Storage>().require_model_storage()?;
        model_deletion::authorize_review(&app.state::<Storage>(), operation)?;
        Self::acquire_worker(app, operation, DeletionLane::Model)
    }
    #[cfg(any(unix, windows))]
    pub(super) fn acquire_model_deletion_cancelled(
        app: &AppHandle,
        operation: Option<&str>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        if cancelled() {
            return Err("モデル削除の確認を中止しました".into());
        }
        app.state::<Storage>().require_model_storage()?;
        model_deletion::authorize_review(&app.state::<Storage>(), operation)?;
        Self::acquire_worker_cancelled(app, operation, DeletionLane::Model, &cancelled)
    }
    #[cfg(any(unix, windows))]
    pub(super) fn acquire_audio_deletion(
        app: &AppHandle,
        operation: Option<&str>,
    ) -> Result<Self, String> {
        audio_deletion::authorize_review(&app.state::<Storage>(), operation)?;
        Self::acquire_worker(app, operation, DeletionLane::Audio)
    }
    fn acquire_worker(
        app: &AppHandle,
        deletion_operation: Option<&str>,
        lane: DeletionLane,
    ) -> Result<Self, String> {
        Self::acquire_worker_cancelled(app, deletion_operation, lane, &|| false)
    }
    fn acquire_worker_cancelled(
        app: &AppHandle,
        deletion_operation: Option<&str>,
        lane: DeletionLane,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        let importing = app
            .state::<crate::import_controller::ImportController>()
            .snapshot()?;
        let recording = app
            .state::<crate::session::SessionStore>()
            .snapshot()
            .is_active();
        let import_blocked = importing.busy || importing.recording_blocked;
        let analysis = app.state::<AnalysisController>();
        let _waiting = if matches!(lane, DeletionLane::Audio) {
            NoticeWait::new(app, None)
        } else {
            None
        };
        #[cfg(any(unix, windows))]
        let lease = if let Some(operation) = deletion_operation {
            if matches!(lane, DeletionLane::Audio) {
                analysis.begin_audio_deletion_maintenance(
                    &app.state::<Storage>(),
                    operation,
                    recording,
                    import_blocked,
                    cancelled,
                )?
            } else if matches!(lane, DeletionLane::Model) {
                analysis.begin_model_deletion_maintenance(
                    &app.state::<Storage>(),
                    operation,
                    recording,
                    import_blocked,
                    cancelled,
                )?
            } else {
                analysis.begin_deletion_maintenance(
                    &app.state::<Storage>(),
                    operation,
                    recording,
                    import_blocked,
                    cancelled,
                )?
            }
        } else {
            if matches!(lane, DeletionLane::Audio) {
                analysis.begin_deletion_wait(recording, import_blocked, cancelled)?
            } else if matches!(lane, DeletionLane::Model) {
                analysis.begin_model_deletion(recording, import_blocked, cancelled)?
            } else {
                analysis.begin_data_maintenance_wait(recording, import_blocked, cancelled)?
            }
        };
        #[cfg(not(any(unix, windows)))]
        let lease = {
            let _ = (deletion_operation, lane);
            analysis.begin_data_maintenance_wait(recording, import_blocked, &|| false)?
        };
        if deletion_operation.is_none() {
            app.state::<Storage>().require_global_data_writable()?;
        }

        let admission = Self {
            app: app.clone(),
            lease: Some(lease),
        };
        if !admission
            .lease
            .as_ref()
            .is_some_and(|lease| lease.is_model_deletion())
        {
            app.state::<crate::input_status::archived::ArchivedInputs>()
                .evict(None)?;
        }
        Ok(admission)
    }
    pub(super) fn cancelled(&self) -> bool {
        self.lease.as_ref().is_none_or(|lease| lease.cancelled())
    }
    pub(super) fn proof(
        &self,
    ) -> Option<&crate::analysis_worker::data_maintenance::DataMaintenanceLease> {
        self.lease.as_ref()
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let model_deletion = self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.is_model_deletion());
        let meeting = self
            .lease
            .as_ref()
            .and_then(|lease| lease.meeting())
            .map(str::to_owned);
        if let Some(meeting) = &meeting {
            if let Err(error) = self
                .app
                .state::<Storage>()
                .release_meeting_deletion(meeting)
            {
                crate::internal_logs::report_error("meeting_deletion", &error);
            }
        }
        drop(self.lease.take());

        if !self.app.state::<Storage>().restart_required() {
            let _ = AnalysisController::kick(&self.app);
        }
    }
}
