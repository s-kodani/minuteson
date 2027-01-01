//! Connects a model preparation or download to the application: observations,
//! wait events and waking the worker after the lease is released.
use super::*;
use mon_admission::model_preparation::ModelPreparationLease;
use std::cell::Cell;

struct WakeWorker<'a>(&'a AppHandle);

impl Drop for WakeWorker<'_> {
    fn drop(&mut self) {
        // Run after the actual lease drops, even if a blocking task panics or
        // the IPC receiver disappears. Recording/exit/import gates still win.
        let _ = AnalysisController::kick(self.0);
    }
}

impl AnalysisController {
    /// `stopped_by_app` には、録音の開始か終了がこの準備を止めたかを残す。
    pub(crate) fn with_model_preparation<T>(
        app: &AppHandle,
        operation_id: Option<&str>,
        cancelled: &impl Fn() -> bool,
        stopped_by_app: &Cell<bool>,
        work: impl FnOnce(&ModelPreparationLease<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        Self::with_preparation(app, operation_id, cancelled, stopped_by_app, false, work)
    }

    pub(crate) fn with_model_download<T>(
        app: &AppHandle,
        operation_id: &str,
        cancelled: &impl Fn() -> bool,
        work: impl FnOnce(&ModelPreparationLease<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        Self::with_preparation(
            app,
            Some(operation_id),
            cancelled,
            &Cell::new(false),
            true,
            work,
        )
    }

    fn with_preparation<T>(
        app: &AppHandle,
        operation_id: Option<&str>,
        cancelled: &impl Fn() -> bool,
        stopped_by_app: &Cell<bool>,
        resumable: bool,
        work: impl FnOnce(&ModelPreparationLease<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        crate::internal_logs::observe(
            crate::internal_logs::Context {
                category: "model".into(),
                operation_id: operation_id.map(str::to_owned),
                ..Default::default()
            },
            || {
                app.state::<Storage>().require_model_storage()?;
                app.state::<Storage>().require_global_data_writable()?;
                let _wake = WakeWorker(app);
                let controller = app.state::<Self>();
                let importing = app
                    .state::<crate::import_controller::ImportController>()
                    .snapshot()?;
                let lease = controller.begin_preparation(
                    app.state::<crate::session::SessionStore>()
                        .snapshot()
                        .is_active(),
                    importing.busy || importing.recording_blocked,
                    cancelled,
                    resumable,
                )?;
                app.state::<Storage>().require_global_data_writable()?;
                let result = (|| {
                    lease.wait_for_worker(cancelled, |waiting| {
                        crate::internal_logs::phase(
                            "model",
                            operation_id.map(str::to_owned),
                            None,
                            if waiting { "waiting" } else { "preparing" },
                            None,
                        );
                        if let Some(operation_id) = operation_id {
                            let _ = app.emit(
                                "model-preparation-wait",
                                serde_json::json!({
                                    "operationId": operation_id, "waiting": waiting,
                                }),
                            );
                        }
                    })?;
                    app.state::<Storage>().require_model_storage()?;
                    work(&lease)
                })();
                stopped_by_app.set(lease.cancelled());
                result
            },
        )
    }
}
