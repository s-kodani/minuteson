#[cfg(any(target_os = "macos", windows))]
use crate::bootstrap;
use crate::storage::{self, Meeting, MeetingListItem, Storage};
use tauri::{Emitter, Manager, State, WebviewWindow};

#[tauri::command]
pub(crate) fn get_ui_preferences(
    window: WebviewWindow,
) -> Result<storage::UiPreferencesSnapshot, mon_contracts::AppError> {
    let result: Result<storage::UiPreferencesSnapshot, String> =
        (|| window.state::<Storage>().ui_preferences())();
    result.map_err(|message| mon_contracts::AppError::from_command("get_ui_preferences", message))
}

#[tauri::command]
pub(crate) fn get_model_download_guidance(
    window: WebviewWindow,
) -> Result<storage::model_download_guidance::Guidance, mon_contracts::AppError> {
    let result = (|| {
        let app = window.app_handle().clone();
        app.state::<Storage>().model_download_guidance()
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_model_download_guidance", message)
    })
}

#[tauri::command]
pub(crate) fn dismiss_model_download_guidance(
    window: WebviewWindow,
) -> Result<storage::model_download_guidance::Guidance, mon_contracts::AppError> {
    let result = (|| {
        let app = window.app_handle().clone();
        app.state::<Storage>().dismiss_model_download_guidance()
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("dismiss_model_download_guidance", message)
    })
}

#[tauri::command]
pub(crate) fn save_ui_preferences(
    window: WebviewWindow,
    expected_lock_version: i64,
    payload: storage::UiPreferences,
) -> Result<storage::UiPreferencesSnapshot, mon_contracts::AppError> {
    let result: Result<storage::UiPreferencesSnapshot, String> = (|| {
        let saved = window
            .state::<Storage>()
            .save_ui_preferences(expected_lock_version, payload)?;
        // A hint only: every window reloads Storage. A missed event is covered by
        // the read on focus; event failure must not hide an already committed setting.
        let _ = window
            .app_handle()
            .emit("ui-preferences-changed", saved.lock_version);
        Ok(saved)
    })();
    result.map_err(|message| mon_contracts::AppError::from_command("save_ui_preferences", message))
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
pub(crate) fn get_storage_write_state(
    window: WebviewWindow,
) -> Result<storage::startup_diagnostics::StorageWriteState, mon_contracts::AppError> {
    let storage = window.state::<Storage>();
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(unused_mut))]
    let mut state = storage.storage_write_state();
    #[cfg(any(target_os = "macos", windows))]
    if state.salvage_available {
        state.salvage_available = window
            .state::<bootstrap::Bootstrap>()
            .require_ready_salvage(&storage)
            .is_ok();
    }
    Ok(state)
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
pub(crate) fn add_meeting_tag(
    storage: State<'_, Storage>,
    meeting_id: String,
    name: String,
) -> Result<storage::meeting_tags::MeetingTags, mon_contracts::AppError> {
    let result: Result<storage::meeting_tags::MeetingTags, String> =
        (|| storage.add_meeting_tag(&meeting_id, &name))();
    result.map_err(|message| mon_contracts::AppError::from_command("add_meeting_tag", message))
}

#[tauri::command]
pub(crate) fn remove_meeting_tag(
    storage: State<'_, Storage>,
    meeting_id: String,
    name: String,
) -> Result<storage::meeting_tags::MeetingTags, mon_contracts::AppError> {
    let result: Result<storage::meeting_tags::MeetingTags, String> =
        (|| storage.remove_meeting_tag(&meeting_id, &name))();
    result.map_err(|message| mon_contracts::AppError::from_command("remove_meeting_tag", message))
}

#[tauri::command]
pub(crate) fn rename_meeting(
    storage: State<'_, Storage>,
    id: String,
    title: String,
    expected_lock_version: i64,
) -> Result<Meeting, mon_contracts::AppError> {
    let result: Result<Meeting, String> =
        (|| storage.rename_meeting(&id, &title, expected_lock_version))();
    result.map_err(|message| mon_contracts::AppError::from_command("rename_meeting", message))
}
