//! Desktop IPC for the version-fixed download choices. The choices are built in
//! `mon-model-download`; this module only resolves the app's resource directory.
use tauri::{Manager, WebviewWindow};

#[cfg(all(test, windows))]
pub(crate) use mon_model_download::model_official_catalog::options_windows;
pub(crate) use mon_model_download::model_official_catalog::OptionView;

#[tauri::command]
pub(crate) fn get_official_model_options(
    window: WebviewWindow,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = (|| {
        if window.label() != "main" {
            return Err("モデル選択はメイン画面で行ってください".into());
        }
        serde_json::to_value(native_options(window.app_handle())?).map_err(|e| e.to_string())
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_official_model_options", message)
    })
}

pub(crate) fn native_options(app: &tauri::AppHandle) -> Result<Vec<OptionView>, String> {
    let resources = app.path().resource_dir().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    {
        mon_model_download::model_official_catalog::options_with_bundle(
            &resources.join("asr-runtime"),
        )
    }
    #[cfg(target_os = "windows")]
    {
        mon_model_download::model_official_catalog::options_windows(
            &resources.join("windows-runtime"),
        )
    }
}
