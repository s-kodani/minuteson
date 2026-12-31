//! Desktop IPC for the version-fixed download choices. The choices are built in
//! `mon-model-download`; Windows resolves the app's resource directory here.
use tauri::AppHandle;
#[cfg(windows)]
use tauri::Manager;

#[cfg(all(test, windows))]
pub(crate) use mon_model_download::model_official_catalog::options_windows;
pub(crate) use mon_model_download::model_official_catalog::OptionView;

#[tauri::command]
pub(crate) async fn get_official_model_options(
    app: AppHandle,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    crate::command::blocking("get_official_model_options", move || {
        serde_json::to_value(native_options(&app)?).map_err(|e| e.to_string())
    })
    .await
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
