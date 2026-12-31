use crate::storage::{self, Storage};
use tauri::{AppHandle, Manager};

#[tauri::command]
pub(crate) async fn get_speaker_completion_preferences(
    app: AppHandle,
) -> Result<storage::completion_preferences::Snapshot, mon_contracts::AppError> {
    crate::command::blocking("get_speaker_completion_preferences", move || {
        app.state::<Storage>().speaker_completion_preferences()
    })
    .await
}

#[tauri::command]
pub(crate) async fn save_speaker_completion_preferences(
    app: AppHandle,
    expected_lock_version: i64,
    payload: storage::completion_preferences::CompletionPreferences,
) -> Result<storage::completion_preferences::Snapshot, mon_contracts::AppError> {
    crate::command::blocking("save_speaker_completion_preferences", move || {
        app.state::<Storage>()
            .save_speaker_completion_preferences(expected_lock_version, payload)
    })
    .await
}
