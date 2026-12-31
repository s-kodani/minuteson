#[cfg(any(target_os = "macos", windows))]
use crate::bootstrap;
use crate::storage::{self, Meeting, MeetingListItem, Storage};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[tauri::command]
pub(crate) async fn get_ui_preferences(
    app: AppHandle,
) -> Result<storage::UiPreferencesSnapshot, mon_contracts::AppError> {
    crate::command::blocking("get_ui_preferences", move || {
        app.state::<Storage>().ui_preferences()
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_model_download_guidance(
    app: AppHandle,
) -> Result<storage::model_download_guidance::Guidance, mon_contracts::AppError> {
    crate::command::blocking("get_model_download_guidance", move || {
        app.state::<Storage>().model_download_guidance()
    })
    .await
}

#[tauri::command]
pub(crate) async fn dismiss_model_download_guidance(
    app: AppHandle,
) -> Result<storage::model_download_guidance::Guidance, mon_contracts::AppError> {
    crate::command::blocking("dismiss_model_download_guidance", move || {
        app.state::<Storage>().dismiss_model_download_guidance()
    })
    .await
}

#[tauri::command]
pub(crate) async fn save_ui_preferences(
    app: AppHandle,
    expected_lock_version: i64,
    payload: storage::UiPreferences,
) -> Result<storage::UiPreferencesSnapshot, mon_contracts::AppError> {
    crate::command::blocking("save_ui_preferences", move || {
        let saved = app
            .state::<Storage>()
            .save_ui_preferences(expected_lock_version, payload)?;
        // A hint only: every window reloads Storage. A missed event is covered by
        // the read on focus; event failure must not hide an already committed setting.
        let _ = app.emit("ui-preferences-changed", saved.lock_version);
        Ok(saved)
    })
    .await
}

#[tauri::command]
pub(crate) async fn list_meetings(
    window: WebviewWindow,
) -> Result<Vec<MeetingListItem>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("list_meetings", move || {
        app.state::<Storage>().list_meeting_items()
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_meeting_list_diagnostics(
    window: WebviewWindow,
) -> Result<storage::startup_diagnostics::MeetingListDiagnostics, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_meeting_list_diagnostics", move || {
        app.state::<Storage>().meeting_list_diagnostics()
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_storage_write_state(
    app: AppHandle,
) -> Result<storage::startup_diagnostics::StorageWriteState, mon_contracts::AppError> {
    crate::command::blocking("get_storage_write_state", move || {
        let storage = app.state::<Storage>();
        #[cfg_attr(not(any(target_os = "macos", windows)), allow(unused_mut))]
        let mut state = storage.storage_write_state();
        #[cfg(any(target_os = "macos", windows))]
        if state.salvage_available {
            state.salvage_available = app
                .state::<bootstrap::Bootstrap>()
                .require_ready_salvage(&storage)
                .is_ok();
        }
        Ok(state)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_meeting(
    window: WebviewWindow,
    id: String,
) -> Result<Option<Meeting>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_meeting", move || {
        app.state::<Storage>().get_meeting(&id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn list_meeting_tags(
    window: WebviewWindow,
) -> Result<storage::meeting_tags::MeetingTags, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("list_meeting_tags", move || {
        app.state::<Storage>().list_meeting_tags()
    })
    .await
}

#[tauri::command]
pub(crate) async fn add_meeting_tag(
    app: AppHandle,
    meeting_id: String,
    name: String,
) -> Result<storage::meeting_tags::MeetingTags, mon_contracts::AppError> {
    crate::command::blocking("add_meeting_tag", move || {
        app.state::<Storage>().add_meeting_tag(&meeting_id, &name)
    })
    .await
}

#[tauri::command]
pub(crate) async fn remove_meeting_tag(
    app: AppHandle,
    meeting_id: String,
    name: String,
) -> Result<storage::meeting_tags::MeetingTags, mon_contracts::AppError> {
    crate::command::blocking("remove_meeting_tag", move || {
        app.state::<Storage>()
            .remove_meeting_tag(&meeting_id, &name)
    })
    .await
}

#[tauri::command]
pub(crate) async fn rename_meeting(
    app: AppHandle,
    id: String,
    title: String,
    expected_lock_version: i64,
) -> Result<Meeting, mon_contracts::AppError> {
    crate::command::blocking("rename_meeting", move || {
        app.state::<Storage>()
            .rename_meeting(&id, &title, expected_lock_version)
    })
    .await
}
