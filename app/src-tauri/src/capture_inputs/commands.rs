use crate::capture_inputs;
use crate::capture_scope;
use crate::recorder::RecorderController;
use tauri::{Manager, WebviewWindow};

#[tauri::command]
pub(crate) async fn get_capture_inputs(
    window: WebviewWindow,
) -> Result<capture_inputs::InputDevices, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_capture_inputs", move || {
        RecorderController::inputs(&app)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_capture_applications(
    window: WebviewWindow,
) -> Result<capture_scope::Applications, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_capture_applications", move || {
        RecorderController::applications(&app)
    })
    .await
}
