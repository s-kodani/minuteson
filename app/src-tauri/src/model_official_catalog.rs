//! Desktop IPC for the version-fixed download choices. The choices are built in
//! `mon-model-download`; Windows resolves the app's resource directory here.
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
    #[cfg(target_os = "macos")]
    {
        // macOS の定義はアプリに埋め込まれていて、同梱のファイルを読まない。
        let _ = app;
        mon_model_download::model_official_catalog::options_macos()
    }
    #[cfg(target_os = "windows")]
    {
        let resources = app.path().resource_dir().map_err(|e| e.to_string())?;
        mon_model_download::model_official_catalog::options_windows(
            &resources.join("windows-runtime"),
        )
    }
}
