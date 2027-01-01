//! Dialogs stay behind application commands and their ownership checks.
//! No generic dialog/filesystem permissions are exposed to the WebViews.
//! 題名と拡張子は両方の OS で同じ値を使い、開き方だけを OS ごとに分ける。
use std::path::PathBuf;
use tauri::WebviewWindow;

pub(crate) const BACKUP_EXTENSION: &str = "monbackup";

pub(crate) async fn save(
    window: &WebviewWindow,
    filename: String,
    title: &'static str,
    extension: &'static str,
) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        appkit::save(window, filename, title, extension).await
    }
    #[cfg(target_os = "windows")]
    {
        win::save(window, &filename, title, extension).await
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, filename, title, extension);
        Err("このOSの保存ダイアログはまだ接続していません".into())
    }
}

pub(crate) async fn open_audio(window: &WebviewWindow) -> Result<Option<PathBuf>, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        const TITLE: &str = "音声を取り込む";
        const EXTENSIONS: &[&str] = &mon_media::import::IMPORT_EXTENSIONS;
        #[cfg(target_os = "macos")]
        {
            let messages = appkit::Messages {
                main_thread: "音声選択にはメインスレッドが必要です",
                unfinished: "音声選択を完了できませんでした",
                no_selection: "選択した音声がありません",
                not_local: "ローカル音声ファイルを選んでください",
                no_path: "音声のパスがありません",
                no_response: "音声選択の応答がありません",
            };
            appkit::open_file(window, TITLE, EXTENSIONS, messages).await
        }
        #[cfg(target_os = "windows")]
        {
            win::open_file(window, TITLE, "音声", EXTENSIONS).await
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window;
        Err("このOSの音声選択は保留中です".into())
    }
}

pub(crate) async fn open_backup(window: &WebviewWindow) -> Result<Option<PathBuf>, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        const TITLE: &str = "バックアップから追加復元";
        const EXTENSIONS: &[&str] = &[BACKUP_EXTENSION];
        #[cfg(target_os = "macos")]
        {
            let messages = appkit::Messages {
                main_thread: "バックアップ選択にはメインスレッドが必要です",
                unfinished: "バックアップ選択を完了できませんでした",
                no_selection: "選択したバックアップがありません",
                not_local: "ローカルのバックアップを選んでください",
                no_path: "バックアップのパスがありません",
                no_response: "バックアップ選択の応答がありません",
            };
            appkit::open_file(window, TITLE, EXTENSIONS, messages).await
        }
        #[cfg(target_os = "windows")]
        {
            win::open_file(window, TITLE, "MinutesOnバックアップ", EXTENSIONS).await
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window;
        Err("このOSのバックアップ選択は保留中です".into())
    }
}

/// Directory selection is exposed only through an owned application command.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) async fn pick_directory(
    window: &WebviewWindow,
    title: &str,
) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        appkit::pick_directory(window, title).await
    }
    #[cfg(target_os = "windows")]
    {
        win::pick_directory(window, title).await
    }
}

#[cfg(target_os = "macos")]
mod appkit {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSSavePanel};
    use objc2_foundation::{NSArray, NSString};
    use std::path::PathBuf;
    use tauri::WebviewWindow;

    /// 失敗の表示はダイアログごとに違う。
    #[derive(Clone, Copy)]
    pub(super) struct Messages {
        pub main_thread: &'static str,
        pub unfinished: &'static str,
        pub no_selection: &'static str,
        pub not_local: &'static str,
        pub no_path: &'static str,
        pub no_response: &'static str,
    }

    /// パネルはメインスレッドで開き、応答は画面を止めずに待つ。
    async fn on_main_thread(
        window: &WebviewWindow,
        messages: Messages,
        open: impl FnOnce(MainThreadMarker) -> Result<Option<PathBuf>, String> + Send + 'static,
    ) -> Result<Option<PathBuf>, String> {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        window
            .run_on_main_thread(move || {
                let result = MainThreadMarker::new()
                    .ok_or_else(|| messages.main_thread.to_owned())
                    .and_then(open);
                let _ = send.send(result);
            })
            .map_err(|e| e.to_string())?;
        tauri::async_runtime::spawn_blocking(move || {
            receive
                .recv()
                .map_err(|_| messages.no_response.to_owned())?
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// 取り消しは失敗にしない。
    fn run_modal(panel: &NSSavePanel, messages: Messages) -> Result<Option<PathBuf>, String> {
        let response = panel.runModal();
        if response == NSModalResponseCancel {
            return Ok(None);
        }
        if response != NSModalResponseOK {
            return Err(messages.unfinished.into());
        }
        let url = panel.URL().ok_or(messages.no_selection)?;
        if !url.isFileURL() {
            return Err(messages.not_local.into());
        }
        let path = url.path().ok_or(messages.no_path)?;
        Ok(Some(PathBuf::from(path.to_string())))
    }

    pub(super) async fn save(
        window: &WebviewWindow,
        filename: String,
        title: &'static str,
        extension: &'static str,
    ) -> Result<Option<PathBuf>, String> {
        let messages = Messages {
            main_thread: "保存ダイアログはメインスレッドが必要です",
            unfinished: "保存ダイアログを完了できませんでした",
            no_selection: "保存先がありません",
            not_local: "ローカルの保存先を選んでください",
            no_path: "保存先パスを読み取れません",
            no_response: "保存ダイアログの応答を受け取れません",
        };
        on_main_thread(window, messages, move |mtm| {
            let panel = NSSavePanel::savePanel(mtm);
            panel.setTitle(Some(&NSString::from_str(title)));
            panel.setCanCreateDirectories(true);
            panel.setAllowsOtherFileTypes(false);
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str(
                extension,
            )])));
            // File-type changes can rewrite the name field. Set the full
            // default last so a reused panel does not append it twice.
            panel.setNameFieldStringValue(&NSString::from_str(&filename));
            run_modal(&panel, messages)
        })
        .await
    }

    pub(super) async fn open_file(
        window: &WebviewWindow,
        title: &'static str,
        extensions: &'static [&'static str],
        messages: Messages,
    ) -> Result<Option<PathBuf>, String> {
        on_main_thread(window, messages, move |mtm| {
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setTitle(Some(&NSString::from_str(title)));
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            let types: Vec<_> = extensions.iter().map(|e| NSString::from_str(e)).collect();
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
            run_modal(&panel, messages)
        })
        .await
    }

    pub(super) async fn pick_directory(
        window: &WebviewWindow,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        let messages = Messages {
            main_thread: "フォルダー選択にはメインスレッドが必要です",
            unfinished: "フォルダー選択を完了できませんでした",
            no_selection: "選択先がありません",
            not_local: "ローカルのフォルダーを選択してください",
            no_path: "選択先のパスがありません",
            no_response: "フォルダー選択の応答がありません",
        };
        let title = title.to_owned();
        on_main_thread(window, messages, move |mtm| {
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setTitle(Some(&NSString::from_str(&title)));
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(false);
            run_modal(&panel, messages)
        })
        .await
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::{path::PathBuf, sync::mpsc};
    use tauri::WebviewWindow;
    use tauri_plugin_dialog::{DialogExt, FilePath};

    fn local_path(selected: Option<FilePath>) -> Result<Option<PathBuf>, String> {
        selected
            .map(|path| {
                let path = path.into_path().map_err(|e| e.to_string())?;
                if !path.is_absolute() {
                    return Err("ローカルの絶対パスを選択してください".into());
                }
                Ok(path)
            })
            .transpose()
    }

    async fn receive(
        receiver: mpsc::Receiver<Option<FilePath>>,
    ) -> Result<Option<PathBuf>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            local_path(
                receiver
                    .recv()
                    .map_err(|_| "ファイル選択の応答がありません")?,
            )
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub(super) async fn save(
        window: &WebviewWindow,
        filename: &str,
        title: &str,
        extension: &str,
    ) -> Result<Option<PathBuf>, String> {
        let (send, receiver) = mpsc::channel();
        window
            .dialog()
            .file()
            .set_parent(window)
            .set_title(title)
            .set_file_name(filename)
            .add_filter(title, &[extension])
            .save_file(move |value| {
                let _ = send.send(value);
            });
        receive(receiver).await
    }

    pub(super) async fn open_file(
        window: &WebviewWindow,
        title: &str,
        filter: &str,
        extensions: &[&str],
    ) -> Result<Option<PathBuf>, String> {
        let (send, receiver) = mpsc::channel();
        window
            .dialog()
            .file()
            .set_parent(window)
            .set_title(title)
            .add_filter(filter, extensions)
            .pick_file(move |value| {
                let _ = send.send(value);
            });
        receive(receiver).await
    }

    pub(super) async fn pick_directory(
        window: &WebviewWindow,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        let (send, receiver) = mpsc::channel();
        window
            .dialog()
            .file()
            .set_parent(window)
            .set_title(title)
            .pick_folder(move |value| {
                let _ = send.send(value);
            });
        receive(receiver).await
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cancellation_is_not_an_error_and_relative_paths_are_rejected() {
            assert_eq!(local_path(None).unwrap(), None);
            assert!(local_path(Some(FilePath::Path("relative.wav".into()))).is_err());
            let path = PathBuf::from(r"C:\会議 記録\音声.wav");
            assert_eq!(
                local_path(Some(FilePath::Path(path.clone()))).unwrap(),
                Some(path)
            );
        }
    }
}
