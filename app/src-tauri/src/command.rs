//! コマンドの本体を動かすスレッドと、失敗の返し方。
use mon_contracts::AppError;

/// DB・ディスク・別プロセスを使う本体を、画面を止めないスレッドで動かす。
/// `command` は失敗の分類を決めるので、呼んだコマンドの名前にする。
pub(crate) async fn blocking<T: Send + 'static>(
    command: &'static str,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result)
        .map_err(|message| AppError::from_command(command, message))
}
