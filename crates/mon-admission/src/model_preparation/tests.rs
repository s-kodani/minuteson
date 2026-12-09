use super::*;

#[test]
fn recording_deadline_still_requires_acknowledged_model_download_pause() {
    let controller = Admission::default();
    let lease = controller
        .begin_preparation(false, false, &|| false, true)
        .unwrap();
    controller.state.lock().unwrap().reserve_recording();
    assert!(controller
        .wait_for_recording(Duration::from_millis(10))
        .is_err());
    controller.release_recording();
    assert!(!lease.recording_requested());
    assert!(!lease.cancelled());
    assert!(controller.wait_idle(Duration::ZERO).is_err());
    drop(lease);
    controller.wait_idle(Duration::ZERO).unwrap();
}
