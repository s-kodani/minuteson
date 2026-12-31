use crate::capture_test;
use crate::input_levels;
use crate::playback::PlaybackInfo;
use crate::recorder::RecorderController;
use tauri::{Manager, WebviewWindow};

#[tauri::command]
pub(crate) async fn get_capture_test_snapshot(
    window: WebviewWindow,
    run_id: Option<String>,
) -> Result<Option<capture_test::Snapshot>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_capture_test_snapshot", move || {
        app.state::<capture_test::CaptureTests>()
            .snapshot(run_id.as_deref())
    })
    .await
}

#[tauri::command]
pub(crate) async fn reconcile_capture_test_start(
    window: WebviewWindow,
    run_id: String,
) -> Result<Option<capture_test::Snapshot>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("reconcile_capture_test_start", move || {
        RecorderController::with_transition(&app, || {
            app.state::<capture_test::CaptureTests>()
                .reconcile_start(&run_id)
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn start_capture_test(
    window: WebviewWindow,
    request: capture_test::Request,
) -> Result<capture_test::Snapshot, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("start_capture_test", move || {
        capture_test::start(&app, request)
    })
    .await
}

#[tauri::command]
pub(crate) async fn cancel_capture_test(
    window: WebviewWindow,
    run_id: String,
) -> Result<capture_test::Snapshot, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("cancel_capture_test", move || {
        capture_test::cancel(&app, &run_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn discard_capture_test(
    window: WebviewWindow,
    run_id: String,
) -> Result<(), mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("discard_capture_test", move || {
        capture_test::discard(&app, &run_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_capture_test_levels(
    window: WebviewWindow,
    run_id: String,
) -> Result<input_levels::InputLevels, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_capture_test_levels", move || {
        capture_test::levels(&app, &run_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn prepare_capture_test_playback(
    window: WebviewWindow,
    run_id: String,
    track_kind: String,
    preparation_id: String,
) -> Result<PlaybackInfo, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("prepare_capture_test_playback", move || {
        capture_test::prepare_playback(&app, &run_id, &track_kind, &preparation_id)
    })
    .await
}
