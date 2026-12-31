use crate::recorder::RecorderController;
use crate::recording_confirmation::{
    css_anchor_to_physical, fitted_size, popup_position, StopDecision, StopDecisionStore,
};
use crate::session::{RecordingSnapshot, SessionStore};
use crate::storage::Storage;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

pub const LABEL: &str = "recording-confirmation";
#[derive(serde::Deserialize)]
pub struct PopupAnchor {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

fn physical_anchor(
    window: &WebviewWindow,
    anchor: Option<PopupAnchor>,
    scale: f64,
) -> Option<(i32, i32, u32, u32)> {
    let anchor = anchor?;
    let size = window.inner_size().ok()?;
    let position = window.inner_position().ok()?;
    css_anchor_to_physical(
        (position.x, position.y),
        (size.width, size.height),
        (anchor.x, anchor.y, anchor.width, anchor.height),
        scale,
    )
}
fn emit(app: &AppHandle, value: &StopDecision) {
    let _ = app.emit("recording-confirmation-changed", value);
}
fn restore(app: &AppHandle, value: &StopDecision, cancelled: bool) {
    let handle = app.clone();
    let expected = value.clone();
    let _ = app.run_on_main_thread(move || restore_current(&handle, &expected, cancelled));
}
fn restore_current(app: &AppHandle, value: &StopDecision, cancelled: bool) {
    // A delayed completion must not hide the next decision.
    let current = app.state::<StopDecisionStore>().snapshot();
    if current.id != value.id || current.phase != value.phase {
        return;
    }
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.hide();
    }
    // Completion never brings the main window to the foreground.
    if cancelled {
        if let Some(window) = value
            .origin
            .as_deref()
            .and_then(|label| app.get_webview_window(label))
        {
            // Restore the initiating window's focus only while recording is
            // still active and the panel was not explicitly dismissed.
            if window.label() != "recorder" || crate::recorder_panel::may_present(app) {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }
    }
    if let Some(id) = value.id.as_deref() {
        if app.state::<StopDecisionStore>().take_completed_quit(id) {
            if let Some(main) = app.get_webview_window("main") {
                let _ = main.emit(
                    "main-close-requested",
                    serde_json::json!({ "quit": true, "afterRecording": id }),
                );
            }
        }
    }
}
pub fn session_changed(app: &AppHandle, recording: &RecordingSnapshot) -> StopDecision {
    let (value, changed) = app.state::<StopDecisionStore>().observe_changed(recording);
    if changed {
        emit(app, &value);
        if !value.visible() {
            restore(app, &value, false);
        }
    }
    value
}
pub fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.set_focus();
    }
}

#[tauri::command]
pub fn get_recording_confirmation(
    window: WebviewWindow,
) -> Result<StopDecision, mon_contracts::AppError> {
    let result: Result<StopDecision, String> = Ok(session_changed(
        window.app_handle(),
        &window.state::<SessionStore>().snapshot(),
    ));
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_recording_confirmation", message)
    })
}
#[tauri::command]
pub async fn request_recording_confirmation(
    window: WebviewWindow,
    quit: Option<bool>,
    anchor: Option<PopupAnchor>,
) -> Result<StopDecision, mon_contracts::AppError> {
    // DB の読み取りだけを専用のスレッドで行う。ウィンドウの操作は、録音パネルの
    // 同期と同じ画面のスレッドで行う。
    let app = window.app_handle().clone();
    let titled = crate::command::blocking("request_recording_confirmation", move || {
        let Some(id) = app.state::<SessionStore>().snapshot().meeting_id else {
            return Ok(None);
        };
        let meeting = app.state::<Storage>().get_meeting(&id)?;
        Ok(meeting.map(|meeting| (id, meeting.title)))
    })
    .await?;
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    let source = window.clone();
    let result: Result<StopDecision, String> = async {
        window
            .run_on_main_thread(move || {
                let _ = sender.try_send(present_confirmation(source, quit, anchor, titled));
            })
            .map_err(|e| e.to_string())?;
        receiver
            .recv()
            .await
            .ok_or("録音確認の表示を完了できませんでした")?
    }
    .await;
    result.map_err(|message| {
        mon_contracts::AppError::from_command("request_recording_confirmation", message)
    })
}
fn present_confirmation(
    window: WebviewWindow,
    quit: Option<bool>,
    anchor: Option<PopupAnchor>,
    titled: Option<(String, String)>,
) -> Result<StopDecision, String> {
    let app = window.app_handle();
    let recording = app.state::<SessionStore>().snapshot();
    session_changed(app, &recording);
    // 名前を読んだ後に録音が入れ替わった場合は、別の会議の名前を出さない。
    let title = titled
        .filter(|(id, _)| recording.meeting_id.as_deref() == Some(id))
        .map_or_else(|| "現在の録音".into(), |(_, title)| title);
    let store = app.state::<StopDecisionStore>();
    let (value, created) = if quit.unwrap_or(false) {
        store.request_for_exit(&recording, window.label(), title, true)?
    } else {
        store.request(&recording, window.label(), title)?
    };
    if !value.visible() {
        return Ok(value);
    }
    let present = || -> Result<(), String> {
        let popup = app
            .get_webview_window(LABEL)
            .ok_or("録音確認ウィンドウがありません")?;
        if created {
            let monitor = window
                .current_monitor()
                .map_err(|e| e.to_string())?
                .ok_or("録音画面のモニターを確認できません")?;
            let area = monitor.work_area();
            let (width, height) =
                fitted_size((area.size.width, area.size.height), monitor.scale_factor())?;
            let source = window.outer_position().map_err(|e| e.to_string())?;
            let source_size = window.outer_size().map_err(|e| e.to_string())?;
            // CSS coordinates belong to the source WebView. Its active DPI can
            // differ from the selected monitor during a display transition.
            let source_scale = window.scale_factor().unwrap_or(monitor.scale_factor());
            let anchor = physical_anchor(&window, anchor, source_scale);
            let (x, y) = popup_position(
                (area.position.x, area.position.y),
                (area.size.width, area.size.height),
                (source.x, source.y),
                (source_size.width, source_size.height),
                anchor,
                (width, height),
                window.label() == "recorder",
                monitor.scale_factor(),
            );
            popup
                .set_position(PhysicalPosition::new(x, y))
                .map_err(|e| e.to_string())?;
            popup
                .set_size(PhysicalSize::new(width, height))
                .map_err(|e| e.to_string())?;
        }
        popup.set_always_on_top(true).map_err(|e| e.to_string())?;
        popup.show().map_err(|e| e.to_string())?;
        popup.set_focus().map_err(|e| e.to_string())?;
        // A panel failure must not block the stop confirmation itself.
        let _ = crate::recorder_panel::synchronize(app);
        Ok(())
    };
    if let Err(error) = present() {
        if let Some(current) = created
            .then(|| value.id.as_deref().and_then(|id| store.dismiss(id).ok()))
            .flatten()
        {
            emit(app, &current);
            restore(app, &current, false);
        }
        return Err(format!(
        "録音確認を表示できません。新しい停止は送っていません。確認ウィンドウの状態を再確認してください: {error}"
    ));
    }
    if created {
        emit(app, &value);
    }
    let current = session_changed(app, &app.state::<SessionStore>().snapshot());
    Ok(current)
}
#[tauri::command]
pub async fn decide_recording_confirmation(
    window: WebviewWindow,
    id: String,
    stop: bool,
    expected_preparing: bool,
) -> Result<StopDecision, mon_contracts::AppError> {
    let result: Result<StopDecision, String> = async move {
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || {
            decide_recording_confirmation_blocking(&app, &id, stop, expected_preparing)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    result.map_err(|message| {
        mon_contracts::AppError::from_command("decide_recording_confirmation", message)
    })
}
fn decide_recording_confirmation_blocking(
    app: &AppHandle,
    id: &str,
    stop: bool,
    expected_preparing: bool,
) -> Result<StopDecision, String> {
    let store = app.state::<StopDecisionStore>();
    if !stop {
        let value = store.dismiss(id)?;
        emit(app, &value);
        restore(app, &value, true);
        return Ok(value);
    }
    let session = store.claim(
        id,
        expected_preparing,
        &app.state::<SessionStore>().snapshot(),
    )?;
    let accepted = store.snapshot();
    emit(app, &accepted);
    restore(app, &accepted, false);
    if let Err(error) = RecorderController::stop_session(app, &session) {
        let value = store.fail(id, error);
        emit(app, &value);
        restore(app, &value, false);
        return Ok(value);
    }
    Ok(session_changed(
        app,
        &app.state::<SessionStore>().snapshot(),
    ))
}
pub fn close_requested(app: &AppHandle) {
    let value = app.state::<StopDecisionStore>().snapshot();
    if let Some(id) = value.id.as_deref() {
        if let Ok(cancelled) = app.state::<StopDecisionStore>().dismiss(id) {
            emit(app, &cancelled);
            restore(app, &cancelled, true);
        }
    }
}

pub fn hide_recorder(app: &AppHandle) -> Result<(), String> {
    // Visibility only: never stops, saves or decides a recording.
    crate::recorder_panel::dismiss(app);
    if let Some(panel) = app.get_webview_window("recorder") {
        crate::recorder_panel::hide(&panel)?;
    } else if app.state::<SessionStore>().snapshot().is_active() {
        return Err("録音パネルがありません".into());
    }
    if let Some(main) = app.get_webview_window("main") {
        if !main.is_visible().map_err(|e| e.to_string())? {
            main.show().map_err(|e| e.to_string())?;
            main.set_focus().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
