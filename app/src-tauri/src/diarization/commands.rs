use crate::storage::{self, Storage};
use tauri::{AppHandle, Manager};

/// 話者分離のバックエンドごとにできること。画面はモデル名ではなく、この値で表示を決める。
#[tauri::command]
pub(crate) fn get_diarization_backends(
) -> Result<Vec<mon_models::engine::diarization::Descriptor>, mon_contracts::AppError> {
    let result: Result<Vec<mon_models::engine::diarization::Descriptor>, String> =
        Ok(mon_models::engine::diarization::descriptors().to_vec());
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_diarization_backends", message)
    })
}

#[tauri::command]
pub(crate) async fn get_diarization_preferences(
    app: AppHandle,
) -> Result<storage::DiarizationPreferencesSnapshot, mon_contracts::AppError> {
    crate::command::blocking("get_diarization_preferences", move || {
        app.state::<Storage>().diarization_preferences()
    })
    .await
}
