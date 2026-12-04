use crate::analysis_worker::AnalysisController;
use mon_storage::test_support::audio_deletion::*;

#[test]
fn completion_requires_files_finished_and_live_actual_lease() {
    let (_root, storage, meeting, path) = fixture();
    let controller = AnalysisController::default();
    let lease = controller
        .begin_data_maintenance(false, false, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let op = prepare(&storage, &meeting, &lease);
    assert!(finish(
        &storage,
        &op,
        &lease,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert!(path.exists());
    start(
        &storage,
        &op,
        &lease,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(finish(
        &storage,
        &op,
        &lease,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    run(
        &storage,
        &op,
        &lease,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(finish(&storage, &op, &lease, &|| true).is_err());
    controller.begin_exit().unwrap();
    controller.abort_shutdown();
    assert!(finish(
        &storage,
        &op,
        &lease,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert_eq!(phase(&storage, &op), "cleanup");
}
