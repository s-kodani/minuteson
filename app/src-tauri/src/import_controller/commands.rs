use crate::analysis_worker::AnalysisController;
use crate::import_controller::{self, ImportController};
use tauri::{Manager, WebviewWindow};

#[tauri::command]
pub(crate) fn get_audio_import(
    window: WebviewWindow,
) -> Result<import_controller::Snapshot, mon_contracts::AppError> {
    let result: Result<import_controller::Snapshot, String> =
        window.state::<ImportController>().snapshot();
    result.map_err(|message| mon_contracts::AppError::from_command("get_audio_import", message))
}

#[tauri::command]
pub(crate) async fn select_audio_import(
    window: WebviewWindow,
    path: Option<std::path::PathBuf>,
) -> Result<import_controller::Snapshot, mon_contracts::AppError> {
    let result: Result<import_controller::Snapshot, String> = async move {
        if let Some(retired) = window.state::<AnalysisController>().model_cleanup_retired() {
            return Err(mon_admission::model_cleanup::cleanup_blocks_import(retired));
        }
        ImportController::select(&window, path).await
    }
    .await;
    result.map_err(|message| mon_contracts::AppError::from_command("select_audio_import", message))
}

#[tauri::command]
pub(crate) fn start_audio_import(
    window: WebviewWindow,
    request: import_controller::StartRequest,
) -> Result<import_controller::Snapshot, mon_contracts::AppError> {
    let result: Result<import_controller::Snapshot, String> = (|| {
        if let Some(retired) = window.state::<AnalysisController>().model_cleanup_retired() {
            return Err(mon_admission::model_cleanup::cleanup_blocks_import(retired));
        }
        ImportController::start(window.app_handle(), request)
    })();
    result.map_err(|message| mon_contracts::AppError::from_command("start_audio_import", message))
}

#[tauri::command]
pub(crate) fn cancel_audio_import(
    window: WebviewWindow,
    token: String,
) -> Result<import_controller::Snapshot, mon_contracts::AppError> {
    let result: Result<import_controller::Snapshot, String> =
        ImportController::cancel_from_app(window.app_handle(), &token);
    result.map_err(|message| mon_contracts::AppError::from_command("cancel_audio_import", message))
}
