//! 画面が定期的に読み直さなくて済むように、状態の変化をメイン画面へ知らせる。

use crate::{
    analysis_preparation, analysis_worker::AnalysisController, recording_recovery::Recovery,
    storage::Storage,
};
use std::sync::mpsc::sync_channel;
use std::time::Duration;
use tauri::{Emitter, Manager};

/// 解析の表の書き込みと準備の進みをまとめる時間。
const RECORDS_WINDOW: Duration = Duration::from_millis(200);
/// 受付可否は操作できるかに関わるため、短くまとめる。
const ADMISSION_WINDOW: Duration = Duration::from_millis(50);

/// 短い間の合図を1回の `deliver` にまとめる。待つ間と送る間に届いた合図は次の回になるため、
/// 最後の状態は必ず届く。返す関数は止まらないので、ロックを持つ側からも呼べる。
fn coalesce(
    window: Duration,
    mut deliver: impl FnMut() + Send + 'static,
) -> impl Fn() + Send + Sync + 'static {
    let (signal, changes) = sync_channel::<()>(1);
    std::thread::spawn(move || {
        while changes.recv().is_ok() {
            std::thread::sleep(window);
            while changes.try_recv().is_ok() {}
            deliver();
        }
    });
    move || {
        let _ = signal.try_send(());
    }
}

/// 保存先に依らない状態の変化を知らせる。起動時に1回だけ呼ぶ。
pub(crate) fn watch_runtime(app: &tauri::AppHandle) {
    let handle = app.clone();
    app.state::<AnalysisController>()
        .on_change(coalesce(ADMISSION_WINDOW, move || {
            let _ = handle.emit_to("main", "data-state-changed", ());
        }));
    let handle = app.clone();
    let preparation = coalesce(RECORDS_WINDOW, move || {
        let _ = handle.emit_to("main", "analysis-preparation-changed", ());
    });
    analysis_preparation::on_change(move |_| preparation());
    let handle = app.clone();
    app.state::<Recovery>().on_release(move |snapshot| {
        let _ = handle.emit_to("main", "recording-recovery-changed", snapshot);
    });
}

/// 解析の工程・ジョブと会議の変化を知らせる。準備状況の一覧も同じ表から読む。
pub(crate) fn watch_storage(app: &tauri::AppHandle) -> Result<(), String> {
    let handle = app.clone();
    let records = coalesce(RECORDS_WINDOW, move || {
        handle.state::<Storage>().settle_writes();
        let _ = handle.emit_to("main", "analysis-records-changed", ());
        let _ = handle.emit_to("main", "analysis-preparation-changed", ());
    });
    app.state::<Storage>().watch_records(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const LIMIT: Duration = Duration::from_secs(5);

    #[test]
    fn a_burst_of_signals_is_delivered_together() {
        let (send, delivered) = mpsc::channel();
        let signal = coalesce(Duration::from_millis(200), move || {
            let _ = send.send(());
        });
        for _ in 0..1000 {
            signal();
        }
        delivered.recv_timeout(LIMIT).unwrap();
        // まとめている間に届いた分は、多くても次の1回になる。
        let extra = std::iter::from_fn(|| delivered.recv_timeout(Duration::from_millis(600)).ok());
        assert!(extra.count() <= 1);
    }

    #[test]
    fn a_signal_during_delivery_is_delivered_again() {
        let (started, starts) = mpsc::channel();
        let (release, gate) = mpsc::channel::<()>();
        let signal = coalesce(Duration::from_millis(1), move || {
            let _ = started.send(());
            let _ = gate.recv_timeout(LIMIT);
        });
        signal();
        starts.recv_timeout(LIMIT).unwrap();
        signal();
        release.send(()).unwrap();
        starts.recv_timeout(LIMIT).unwrap();
        release.send(()).unwrap();
    }
}
