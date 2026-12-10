use crate::storage::{self, Storage};
use crate::window_environment::require_main_window;
use tauri::{Manager, WebviewWindow};

/// 話者分離のバックエンドごとにできること。画面はモデル名ではなく、この値で表示を決める。
#[tauri::command]
pub(crate) fn get_diarization_backends(
    window: WebviewWindow,
) -> Result<Vec<mon_models::engine::diarization::Descriptor>, mon_contracts::AppError> {
    let result: Result<Vec<mon_models::engine::diarization::Descriptor>, String> = (|| {
        require_main_window(
            &window,
            "Only the main window can read diarization settings",
        )?;
        Ok(mon_models::engine::diarization::DESCRIPTORS.to_vec())
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_diarization_backends", message)
    })
}

#[tauri::command]
pub(crate) fn get_diarization_preferences(
    window: WebviewWindow,
) -> Result<storage::DiarizationPreferencesSnapshot, mon_contracts::AppError> {
    let result: Result<storage::DiarizationPreferencesSnapshot, String> = (|| {
        require_main_window(
            &window,
            "Only the main window can read diarization settings",
        )?;
        window.state::<Storage>().diarization_preferences()
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_diarization_preferences", message)
    })
}
