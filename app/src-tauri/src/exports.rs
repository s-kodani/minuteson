pub(crate) mod commands;

pub(crate) use mon_native::publication::Destination;

use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Default)]
pub(crate) struct ExportController(Arc<AtomicBool>);
pub(crate) struct ExportLease(Arc<AtomicBool>);
impl Drop for ExportLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
impl ExportController {
    pub(crate) fn begin(&self) -> Result<ExportLease, String> {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "書き出し操作が進行中です")?;
        Ok(ExportLease(self.0.clone()))
    }
    pub(crate) fn active(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
pub(crate) async fn save_dialog(
    window: &tauri::WebviewWindow,
    filename: String,
) -> Result<Option<PathBuf>, String> {
    save_dialog_with(window, filename, "議事録をMarkdownで保存", "md").await
}

pub(crate) async fn save_dialog_with(
    window: &tauri::WebviewWindow,
    filename: String,
    title: &'static str,
    extension: &'static str,
) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        window
            .run_on_main_thread(move || {
                use objc2::MainThreadMarker;
                use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSSavePanel};
                use objc2_foundation::{NSArray, NSString};
                let result = (|| -> Result<Option<PathBuf>, String> {
                    let mtm = MainThreadMarker::new()
                        .ok_or("保存ダイアログはメインスレッドが必要です")?;
                    let panel = NSSavePanel::savePanel(mtm);
                    panel.setTitle(Some(&NSString::from_str(title)));
                    panel.setCanCreateDirectories(true);
                    panel.setAllowsOtherFileTypes(false);
                    #[allow(deprecated)]
                    panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
                        NSString::from_str(extension),
                    ])));
                    // File-type changes can rewrite the name field. Set the full
                    // default last so a reused panel does not append it twice.
                    panel.setNameFieldStringValue(&NSString::from_str(&filename));
                    let response = panel.runModal();
                    if response == NSModalResponseCancel {
                        return Ok(None);
                    }
                    if response != NSModalResponseOK {
                        return Err("保存ダイアログを完了できませんでした".into());
                    }
                    let url = panel.URL().ok_or("保存先がありません")?;
                    if !url.isFileURL() {
                        return Err("ローカルの保存先を選んでください".into());
                    }
                    let path = url.path().ok_or("保存先パスを読み取れません")?;
                    Ok(Some(PathBuf::from(path.to_string())))
                })();
                let _ = send.send(result);
            })
            .map_err(|e| e.to_string())?;
        tauri::async_runtime::spawn_blocking(move || {
            receive
                .recv()
                .map_err(|_| "保存ダイアログの応答を受け取れません".to_owned())?
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(target_os = "windows")]
    {
        crate::platform_dialog::save(window, &filename, title, extension).await
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, filename, title, extension);
        Err("このOSの保存ダイアログはまだ接続していません".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_excludes_double_export_and_releases_on_failure() {
        let c = ExportController::default();
        let lease = c.begin().unwrap();
        assert!(c.active());
        assert!(c.begin().is_err());
        drop(lease);
        assert!(!c.active());
        assert!(c.begin().is_ok());
    }
}
