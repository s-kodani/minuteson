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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        pin::pin,
        sync::{Arc, Mutex},
        task::{Context, Waker},
    };

    #[test]
    fn the_calling_thread_is_not_held_while_the_work_waits_for_a_lock() {
        // 会議の削除の完了などが持つ DB のロックの代わり。
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let shared = lock.clone();
        let mut call = pin!(blocking("get_ui_preferences", move || {
            drop(shared.lock().map_err(|e| e.to_string())?);
            Ok(())
        }));
        assert!(call
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        drop(held);
        tauri::async_runtime::block_on(call).unwrap();
    }
}
