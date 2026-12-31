use crate::analysis_worker::AnalysisController;
use crate::capture_scope;
use crate::capture_test;
use crate::import_controller::ImportController;
use crate::input_levels;
use crate::input_status;
use crate::internal_logs;
use crate::recorder::{self, RecorderController};
use crate::recording_confirmation::StopDecisionStore;
use crate::recording_windows;
use crate::recording_writes;
use crate::session::{RecordingSnapshot, SessionStore};
use crate::storage::Storage;
use tauri::{Manager, WebviewWindow};

#[tauri::command]
pub(crate) async fn get_recording_levels(
    window: WebviewWindow,
    session_id: String,
) -> Result<input_levels::InputLevels, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_recording_levels", move || {
        RecorderController::levels(&app, &session_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_recording_writes(
    window: WebviewWindow,
    session_id: String,
) -> Result<recording_writes::Snapshot, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_recording_writes", move || {
        RecorderController::writes(&app, &session_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_recording_input_status(
    window: WebviewWindow,
    session_id: String,
) -> Result<input_status::Snapshot, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_recording_input_status", move || {
        RecorderController::input_status(&app, &session_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_recording_input_history_status(
    window: WebviewWindow,
    session_id: String,
) -> Result<input_status::persistence::Snapshot, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_recording_input_history_status", move || {
        let result = RecorderController::input_history_status(&app, &session_id);
        input_status::diagnostics::read_result(
            "live-journal/input-journal-status.json",
            Some(&session_id),
            None,
            result.as_ref().err().map(String::as_str),
        );
        result
    })
    .await
}

#[tauri::command]
pub(crate) fn capture_available(window: WebviewWindow) -> Result<bool, mon_contracts::AppError> {
    let result: Result<bool, String> =
        (|| Ok(RecorderController::available(window.app_handle())))();
    result.map_err(|message| mon_contracts::AppError::from_command("capture_available", message))
}

#[tauri::command]
pub(crate) async fn start_recording(
    window: WebviewWindow,
    meeting_id: String,
    microphone_uid: Option<String>,
    capture_scope: capture_scope::CaptureScope,
    new_title: Option<String>,
) -> Result<RecordingSnapshot, mon_contracts::AppError> {
    async move {
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || {
            RecorderController::with_transition(&app, || {
                Ok(
                    (|| -> Result<RecordingSnapshot, mon_contracts::AppError> {
                        app.state::<capture_test::CaptureTests>().require_empty()?;
                        if app.state::<StopDecisionStore>().snapshot().visible() {
                            return Err("録音確認を完了してから開始してください".into());
                        }
                        if app.state::<SessionStore>().snapshot().is_active() {
                            return Err("別の録音が進行中です".into());
                        }
                        app.state::<Storage>().require_data_writable()?;
                        let inputs = RecorderController::inputs(&app)?;
                        if let Some(uid) = microphone_uid.as_deref() {
                            inputs.require_microphone(uid)?;
                        } else {
                            inputs.require_automatic_microphone()?;
                        }
                        RecorderController::require_scope(&app, &capture_scope)?;
                        ImportController::prepare_recording(&app)?;
                        AnalysisController::prepare_recording(&app)?;
                        let result = (|| {
                            recording_windows::prepare(&app)?;
                            if let Some(title) = new_title {
                                app.state::<Storage>()
                                    .create_recording_draft(&meeting_id, &title)?;
                            }
                            RecorderController::start(
                                &app,
                                &meeting_id,
                                microphone_uid.as_deref(),
                                &capture_scope,
                            )
                        })();
                        if result.is_err() {
                            AnalysisController::recording_finished(&app);
                            if let Err(error) = recording_windows::release_if_current(
                                &app,
                                &app.state::<SessionStore>().snapshot(),
                            ) {
                                internal_logs::report_error("recording_windows", &error);
                            }
                        }
                        result.map_err(|error| {
                            mon_contracts::AppError::from_command("start_recording", error)
                        })
                    })(),
                )
            })
        })
        .await
        .map_err(|e| e.to_string())??
    }
    .await
}

#[tauri::command]
pub(crate) async fn select_recording_microphone(
    window: WebviewWindow,
    session_id: String,
    microphone_uid: Option<String>,
) -> Result<u64, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("select_recording_microphone", move || {
        RecorderController::with_transition(&app, || {
            RecorderController::select_input(&app, &session_id, microphone_uid.as_deref())
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_recording_microphone_selection(
    window: WebviewWindow,
    session_id: String,
) -> Result<recorder::MicrophoneSelectionStatus, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_recording_microphone_selection", move || {
        RecorderController::selection_status(&app, &session_id)
    })
    .await
}
