use crate::analysis_worker::AnalysisController;
use crate::job_history;
use crate::model_application;
use crate::model_inspection;
use crate::storage::{self, Storage};
use crate::transcription;
use mon_history::Stopped;
use std::cell::Cell;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[tauri::command]
pub(crate) async fn get_model_profiles(
    app: AppHandle,
) -> Result<Vec<storage::model_profiles::ProfileView>, mon_contracts::AppError> {
    crate::command::blocking("get_model_profiles", move || {
        app.state::<Storage>().model_profiles()
    })
    .await
}

#[tauri::command]
pub(crate) async fn preview_model_profile_application(
    window: WebviewWindow,
    token: String,
    history_operation_id: Option<String>,
    profile: storage::model_profiles::ProfileName,
    package_id: String,
    expected_review_hash: String,
    check_operation_id: String,
    diarization_threads: Option<u32>,
    diarization_cluster_threshold_milli: Option<u32>,
    whisper_vad_options: Option<transcription::vad::VadOptions>,
) -> Result<storage::model_profiles::ApplyPreview, mon_contracts::AppError> {
    let result: Result<storage::model_profiles::ApplyPreview, String> = async move {
        let app = window.app_handle().clone();
        let guard = app.state::<model_inspection::Inspector>().begin(&token)?;
        let models_root = app.state::<Storage>().native_models_root()?.to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let target = app
                .state::<Storage>()
                .history_model_name(&package_id)
                .unwrap_or_default();
            let stopped_by_app = Cell::new(false);
            let stopped = || Stopped {
                by_user: guard.cancelled(),
                by_app: stopped_by_app.get(),
            };
            job_history::model_stage(
                history_operation_id.as_deref(),
                &target,
                false,
                stopped,
                || {
                    AnalysisController::with_model_preparation(
                        &app,
                        Some(&token),
                        &|| guard.cancelled(),
                        &stopped_by_app,
                        |lease| {
                            model_application::preview_with_vad(
                                &app.state::<Storage>(),
                                &models_root,
                                profile,
                                &package_id,
                                &expected_review_hash,
                                &check_operation_id,
                                diarization_threads,
                                diarization_cluster_threshold_milli,
                                whisper_vad_options,
                                &|| guard.cancelled() || lease.cancelled(),
                            )
                        },
                    )
                },
            )
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    result.map_err(|message| {
        mon_contracts::AppError::from_command("preview_model_profile_application", message)
    })
}

#[tauri::command]
pub(crate) async fn apply_model_profile_application(
    window: WebviewWindow,
    token: String,
    history_operation_id: Option<String>,
    preview: storage::model_profiles::ApplyPreview,
) -> Result<storage::model_profiles::ProfileView, mon_contracts::AppError> {
    let result: Result<storage::model_profiles::ProfileView, String> = async move {
        let app = window.app_handle().clone();
        let guard = app.state::<model_inspection::Inspector>().begin(&token)?;
        let models_root = app.state::<Storage>().native_models_root()?.to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let target = app
                .state::<Storage>()
                .history_model_name(&preview.package_id)
                .unwrap_or_default();
            let stopped_by_app = Cell::new(false);
            let stopped = || Stopped {
                by_user: guard.cancelled(),
                by_app: stopped_by_app.get(),
            };
            job_history::model_stage(
                history_operation_id.as_deref(),
                &target,
                false,
                stopped,
                || {
                    AnalysisController::with_model_preparation(
                        &app,
                        Some(&token),
                        &|| guard.cancelled(),
                        &stopped_by_app,
                        |lease| {
                            let applied = model_application::apply(
                                &app.state::<Storage>(),
                                &models_root,
                                &token,
                                &preview,
                                &|| guard.cancelled() || lease.cancelled(),
                            );
                            if applied.is_ok() {
                                // The selection is committed: screens that show the
                                // selected model read it again.
                                let _ = app.emit_to("main", "model-profile-changed", ());
                                AnalysisController::finish_model_application(
                                    &app,
                                    lease,
                                    history_operation_id.as_deref(),
                                    &target,
                                    &preview.package_id,
                                );
                            }
                            applied
                        },
                    )
                },
            )
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    result.map_err(|message| {
        mon_contracts::AppError::from_command("apply_model_profile_application", message)
    })
}
