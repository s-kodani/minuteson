//! Main-window data operations. The operation state, confirmation and work are
//! `mon-data-operations`; here they meet the application: the observations that
//! admission needs, threads, windows, events, history and logs.
//! No work runs on the UI thread.
use crate::analysis_worker::AnalysisController;
#[cfg(any(unix, windows))]
use crate::storage::deletion::audio::operations as audio_deletion;
#[cfg(any(unix, windows))]
use crate::storage::deletion::models::operations as model_deletion;
#[cfg(any(unix, windows))]
use crate::storage::deletion::operations as deletion;
use crate::storage::Storage;
use admission::Admission;
use mon_contracts::{AppError, DeletionKind};
#[cfg(any(unix, windows))]
pub(crate) use mon_data_operations::data_controller::{AudioTarget, ModelTarget};
use mon_data_operations::data_controller::{Completion, Reservation, StartPlan, Work};
pub(crate) use mon_data_operations::data_controller::{DataJob, Kind, Request, Snapshot};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use uuid::Uuid;

mod admission;
#[cfg(any(unix, windows))]
mod automatic;
pub(crate) mod commands;
mod dialog;

#[cfg(any(unix, windows))]
pub(crate) fn finish_interrupted_deletions(app: &AppHandle) -> Result<(), String> {
    automatic::run(app)
}

/// The application's one data controller. The methods here connect the
/// operations that also need the application.
#[derive(Default)]
pub(crate) struct DataController {
    operations: mon_data_operations::data_controller::DataController,
}

impl std::ops::Deref for DataController {
    type Target = mon_data_operations::data_controller::DataController;

    fn deref(&self) -> &Self::Target {
        &self.operations
    }
}

impl DataController {
    fn emit(app: &AppHandle, snapshot: Snapshot) {
        app.state::<Self>().with_history_entry(&snapshot, |entry| {
            crate::job_history::record(entry);
            #[cfg(any(unix, windows))]
            if let Some(receipt) = &snapshot.deletion_receipt {
                if receipt.deleted {
                    crate::job_history::remove_meeting(&receipt.meeting_id);
                }
            }
        });
        let category = snapshot
            .kind
            .map(|kind| format!("{kind:?}").to_lowercase())
            .unwrap_or_else(|| "data".into());
        crate::internal_logs::phase(
            &category,
            snapshot.token.clone(),
            None,
            &snapshot.phase,
            snapshot.error_message.as_deref(),
        );
        let _ = app.emit("data-operation-changed", snapshot);
    }

    pub(crate) async fn select(window: &WebviewWindow, kind: Kind) -> Result<Snapshot, String> {
        if matches!(
            kind,
            Kind::Deletion | Kind::AudioDeletion | Kind::ModelDeletion
        ) {
            return Err("会議または要確認一覧から対象を選択してください".into());
        }
        let app = window.app_handle().clone();
        let admission_app = app.clone();
        let lease =
            tauri::async_runtime::spawn_blocking(move || Admission::acquire(&admission_app))
                .await
                .map_err(|e| e.to_string())??;
        let (snapshot, cancel, previous) = app.state::<Self>().begin(kind)?;
        let token = snapshot.token.clone().ok_or("データ操作IDがありません")?;
        Self::emit(&app, snapshot.clone());
        let selected_window = window.clone();
        // Keep the lease and busy state until the actual dialog response and
        // owned prior selection cleanup complete, even if the RPC disappears.
        tauri::async_runtime::spawn(async move {
            let path = dialog::select(&selected_window, kind).await;
            Self::launch(
                &app,
                token,
                cancel,
                lease,
                Work::Select(kind, path, previous),
            );
        });
        Ok(snapshot)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn delete_salvage_source(
        app: &AppHandle,
        operation_id: &str,
    ) -> Result<mon_contracts::SalvageSourceCleanup, String> {
        let admission = Admission::acquire(app)?;
        if !app
            .state::<Storage>()
            .has_current_salvage_result(operation_id)?
        {
            return Err("現在の保存先に対応する復元結果を確認できません".into());
        }
        app.state::<crate::bootstrap::Bootstrap>()
            .delete_salvage_source(operation_id, &|| admission.cancelled())
    }

    pub(crate) fn start(app: &AppHandle, request: Request) -> Result<Snapshot, AppError> {
        let request_id = request.token.clone();
        let reservation = match app
            .state::<Self>()
            .plan_start(&request, &app.state::<Storage>())?
        {
            StartPlan::Replayed(snapshot) => return Ok(snapshot),
            StartPlan::Reserve(reservation) => reservation,
        };
        let lease = match reservation {
            Reservation::Global => Admission::acquire(app)?,
            #[cfg(any(unix, windows))]
            Reservation::ModelDeletion { operation } => {
                Admission::acquire_model_deletion(app, operation.as_deref()).map_err(|e| {
                    AppError::not_started(
                        DeletionKind::Model,
                        e,
                        operation.clone().or_else(|| Some(request_id.clone())),
                    )
                })?
            }
            #[cfg(any(unix, windows))]
            Reservation::AudioDeletion { operation } => {
                Admission::acquire_audio_deletion(app, operation.as_deref()).map_err(|e| {
                    AppError::not_started(
                        DeletionKind::Audio,
                        e,
                        operation.clone().or_else(|| Some(request_id.clone())),
                    )
                })?
            }
            #[cfg(any(unix, windows))]
            Reservation::MeetingDeletion { meeting, operation } => {
                Admission::acquire_meeting_deletion(app, &meeting, operation.as_deref()).map_err(
                    |e| {
                        AppError::not_started(
                            DeletionKind::Meeting,
                            e,
                            operation.clone().or_else(|| Some(request_id.clone())),
                        )
                    },
                )?
            }
        };
        #[cfg(not(any(unix, windows)))]
        let _ = request_id;
        if let Some((work, cancel, snapshot)) = app.state::<Self>().begin_request(request)? {
            let token = snapshot.token.clone().ok_or("データ操作IDがありません")?;
            Self::emit(app, snapshot.clone());
            Self::launch(app, token, cancel, lease, work);
            Ok(snapshot)
        } else {
            app.state::<Self>().snapshot().map_err(AppError::from)
        }
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn review_deletion(
        app: &AppHandle,
        id: String,
        pending: bool,
    ) -> Result<Snapshot, AppError> {
        let meeting = if pending {
            app.state::<Storage>()
                .deletion_operation_meeting(&id)
                .map_err(|e| AppError::not_started(DeletionKind::Meeting, e, Some(id.clone())))?
        } else {
            id.clone()
        };
        let lease =
            Admission::acquire_meeting_deletion(app, &meeting, pending.then_some(id.as_str()))
                .map_err(|e| {
                    AppError::not_started(DeletionKind::Meeting, e, pending.then(|| id.clone()))
                })?;
        let (snapshot, cancel, previous) = app
            .state::<Self>()
            .begin_deletion(DeletionKind::Meeting, pending.then_some(id.as_str()))?;
        let token = snapshot
            .token
            .clone()
            .ok_or("削除確認の操作IDがありません")?;
        Self::emit(app, snapshot.clone());
        Self::launch(
            app,
            token,
            cancel,
            lease,
            Work::Deletion(id, pending, previous),
        );
        Ok(snapshot)
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn review_audio_deletion(
        app: &AppHandle,
        target: AudioTarget,
    ) -> Result<Snapshot, AppError> {
        let operation = match &target {
            AudioTarget::Pending(id) => Some(id.as_str()),
            _ => None,
        };
        let lease = Admission::acquire_audio_deletion(app, operation).map_err(|e| {
            AppError::not_started(DeletionKind::Audio, e, operation.map(str::to_owned))
        })?;
        let (snapshot, cancel, previous) = app
            .state::<Self>()
            .begin_deletion(DeletionKind::Audio, operation)?;
        let token = snapshot
            .token
            .clone()
            .ok_or("音声削除確認の操作IDがありません")?;
        Self::emit(app, snapshot.clone());
        Self::launch(
            app,
            token,
            cancel,
            lease,
            Work::AudioDeletion(target, previous),
        );
        Ok(snapshot)
    }
    #[cfg(any(unix, windows))]
    pub(crate) fn review_model_deletion(
        app: &AppHandle,
        target: ModelTarget,
    ) -> Result<Snapshot, AppError> {
        let operation = match &target {
            ModelTarget::Pending(id) => Some(id.clone()),
            _ => None,
        };
        let root = app
            .state::<Storage>()
            .native_models_root()
            .map_err(|e| AppError::not_started(DeletionKind::Model, e, operation.clone()))?
            .to_owned();
        let (snapshot, cancel, previous) = app
            .state::<Self>()
            .begin_deletion(DeletionKind::Model, operation.as_deref())?;
        let token = snapshot
            .token
            .clone()
            .ok_or("モデル削除の操作IDがありません")?;
        Self::emit(app, snapshot.clone());
        let acquisition_target = target.clone();
        Self::launch_with_admission(
            app,
            token,
            cancel,
            move |app, cancelled| {
                let operation = match &acquisition_target {
                    ModelTarget::Pending(id) => Some(id.as_str()),
                    _ => None,
                };
                Admission::acquire_model_deletion_cancelled(app, operation, cancelled)
            },
            Work::ModelDeletion(target, root, previous),
        );
        Ok(snapshot)
    }

    fn launch(
        app: &AppHandle,
        token: String,
        cancel: Arc<AtomicBool>,
        lease: Admission,
        work: Work,
    ) {
        Self::launch_with_admission(app, token, cancel, move |_, _| Ok(lease), work);
    }

    fn launch_with_admission(
        app: &AppHandle,
        token: String,
        cancel: Arc<AtomicBool>,
        acquire: impl FnOnce(&AppHandle, &dyn Fn() -> bool) -> Result<Admission, String>
            + Send
            + 'static,
        work: Work,
    ) {
        let worker = app.clone();
        let worker_token = token.clone();
        let spawned = std::thread::Builder::new()
            .name("mon-data-operation".into())
            .spawn(move || {
                let progress_app = worker.clone();
                let progress_token = worker_token.clone();
                let _observations =
                    crate::operation_observation::Scope::enter("data", move |value| {
                        if let Some(snapshot) =
                            progress_app.state::<Self>().observe(&progress_token, value)
                        {
                            Self::emit(&progress_app, snapshot);
                        }
                    });
                #[cfg(any(unix, windows))]
                let _verification = crate::storage::deletion::verification::Scope::enter();
                crate::operation_observation::stage("waiting", None, "bytes");
                let lease = match acquire(&worker, &|| cancel.load(Ordering::Acquire)) {
                    Ok(lease) => lease,
                    Err(error) => {
                        if let Some(snapshot) = worker
                            .state::<Self>()
                            .finish(&worker_token, Completion::failed(error))
                        {
                            Self::emit(&worker, snapshot);
                        }
                        return;
                    }
                };
                let cancelled = || cancel.load(Ordering::Acquire) || lease.cancelled();
                let progress = |phase: &str| {
                    crate::operation_observation::stage(phase, None, "bytes");
                    if let Some(snapshot) = worker.state::<Self>().progress(&worker_token, phase) {
                        Self::emit(&worker, snapshot);
                    }
                };
                let completion = work.run_admitted(
                    &worker.state::<Storage>(),
                    &cancelled,
                    &progress,
                    lease.proof(),
                );
                // Set the permanent admission fence before publishing the result
                // or releasing the temporary lease, including ambiguous cutover.
                if worker.state::<Storage>().restart_required() {
                    worker
                        .state::<AnalysisController>()
                        .require_storage_restart();
                }
                if let Some(snapshot) = worker.state::<Self>().finish(&worker_token, completion) {
                    Self::emit(&worker, snapshot);
                }
                // Snapshot terminalization precedes admission release. Cancellation
                // or a disconnected webview cannot release a running writer.
                drop(lease);
            });
        if let Err(error) = spawned {
            if let Some(snapshot) = app.state::<Self>().finish(
                &token,
                Completion::failed(format!("データ処理を開始できません: {error}")),
            ) {
                Self::emit(app, snapshot);
            }
        }
    }

    pub(crate) fn cancel(app: &AppHandle, token: &str) -> Result<Snapshot, String> {
        let (snapshot, discarded) = app.state::<Self>().request_cancel(token)?;
        Self::emit(app, snapshot.clone());
        if let Some(selection) = discarded {
            let worker = app.clone();
            let token = token.to_string();
            // Owned private copies can be large; cleanup also participates in
            // shutdown waiting but does not need the inference/write lane.
            tauri::async_runtime::spawn_blocking(move || {
                drop(selection);
                let completion = Completion {
                    cancelled: true,
                    ..Default::default()
                };
                if let Some(snapshot) = worker.state::<Self>().finish(&token, completion) {
                    Self::emit(&worker, snapshot);
                }
            });
        }
        Ok(snapshot)
    }

    pub(crate) fn seal_salvage_exit(
        app: &AppHandle,
        expected: &Option<String>,
    ) -> Result<(), String> {
        app.state::<Self>().seal_exit(expected)
    }

    pub(crate) fn shutdown(app: &AppHandle) -> Result<(), String> {
        let selection = app.state::<Self>().stop(Duration::from_secs(15))?;
        drop(selection);
        Ok(())
    }
    pub(crate) fn shutdown_checked(
        app: &AppHandle,
        expected: &Option<String>,
    ) -> Result<(), String> {
        let selection = app
            .state::<Self>()
            .stop_checked(Duration::from_secs(15), Some(expected))?;
        drop(selection);
        Ok(())
    }

    pub(crate) fn abort_shutdown(app: &AppHandle) {
        let snapshot = app.state::<Self>().release_exit();
        Self::emit(app, snapshot);
    }
}
