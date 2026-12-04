//! Tauri commands and native storage admission for startup diagnostics.
#[cfg(any(target_os = "macos", windows))]
pub(crate) use mon_startup::bootstrap::admit_storage;
use mon_startup::startup_attention::Report;
pub(crate) use mon_startup::startup_attention::{Failure, Stage, Startup};
use tauri::{Manager, State, WebviewWindow};

pub(crate) fn show(app: &tauri::AppHandle) {
    let startup = app.state::<Startup>();
    let dedicated_salvage = startup
        .snapshot()
        .is_ok_and(|report| report.requires_dedicated_salvage());
    if !dedicated_salvage {
        let availability = crate::startup_reset::availability(app);
        startup.set_reset_availability(availability);
    }
    for label in ["recorder", "recording-confirmation"] {
        if let Some(window) = app.get_webview_window(label) {
            if label == "recorder" {
                let _ = crate::recorder_panel::hide(&window);
            } else {
                let _ = window.hide();
            }
        }
    }
    if let Some(main) = app.get_webview_window("main") {
        // The main entry reads this report before mounting any workspace
        // provider; do not depend on the WebView's early navigation state.
        let _ = main.show();
    }
}
#[tauri::command]
pub(crate) fn get_startup_report(
    window: WebviewWindow,
    startup: State<'_, Startup>,
) -> Result<Report, mon_contracts::AppError> {
    let result: Result<Report, String> = (|| {
        startup.admit_command(window.label(), "get_startup_report")?;
        Ok(startup.snapshot()?.with_recording_progress(|| {
            window
                .state::<crate::recording_recovery::Recovery>()
                .startup_progress()
        }))
    })();
    result.map_err(|message| mon_contracts::AppError::from_command("get_startup_report", message))
}
#[tauri::command]
pub(crate) fn quit_blocked_startup(
    window: WebviewWindow,
    startup: State<'_, Startup>,
) -> Result<(), mon_contracts::AppError> {
    let result: Result<(), String> = (|| {
        startup.admit_command(window.label(), "quit_blocked_startup")?;
        crate::startup_reset::check_idle(window.app_handle())?;
        crate::startup_salvage::require_idle(window.app_handle())?;
        window.app_handle().exit(0);
        Ok(())
    })();
    result.map_err(|message| mon_contracts::AppError::from_command("quit_blocked_startup", message))
}
