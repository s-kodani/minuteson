use super::*;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn detached_runtime_task_retains_data_admission_after_its_receiver_is_dropped() {
    let controller = Arc::new(AnalysisController::default());
    let lease = controller
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    let (started, ready) = std::sync::mpsc::channel();
    let (release, stop) = std::sync::mpsc::channel();
    let worker = controller.clone();
    let receiver = tauri::async_runtime::spawn(async move {
        let _lease = lease;
        tauri::async_runtime::spawn_blocking(move || {
            started.send(()).unwrap();
            stop.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(worker.data_maintenance_held_for_test());
        })
        .await
        .unwrap();
    });
    ready.recv_timeout(Duration::from_secs(2)).unwrap();
    drop(receiver);
    controller.begin_exit().unwrap();
    assert!(controller.wait_idle(Duration::from_millis(10)).is_err());
    assert!(controller.begin_export().is_err());
    release.send(()).unwrap();
    controller.wait_idle(Duration::from_secs(2)).unwrap();
    assert!(!controller.data_maintenance_held_for_test());
    controller.abort_shutdown();
    assert!(controller.begin_export().is_ok());
}
