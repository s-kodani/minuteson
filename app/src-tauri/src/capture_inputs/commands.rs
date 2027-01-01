use crate::capture_inputs;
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
