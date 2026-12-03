use super::*;

pub(crate) fn inspect_synthetic_copy(storage: &crate::storage::Storage) -> Report {
    use crate::bootstrap::Bootstrap;
    use std::os::unix::fs::DirBuilderExt;
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let config = base.join("config");
    let app_data = base.join("app-data");
    let initial = Bootstrap::open(&config, &app_data).unwrap();
    let seed = crate::storage::Storage::open(initial.root().to_owned()).unwrap();
    initial.initialize(&seed).unwrap();
    drop(seed);
    drop(initial);
    // A current, explicitly prepared test record is not old-root adoption.
    // Production still refuses unregistered pre-bootstrap databases.
    crate::bootstrap::set_test_root(&config, &app_data, storage.root());
    let bootstrap = Bootstrap::open(&config, &app_data).unwrap();
    bootstrap.initialize(storage).unwrap();
    let target = base.join("copy");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&target)
        .unwrap();
    let snapshot = storage
        .prepare_relocation_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    bootstrap
        .begin_move(
            &operation,
            &uuid::Uuid::new_v4().to_string(),
            &target,
            snapshot.manifest_hash(),
            0,
        )
        .unwrap();
    let mut placement = bootstrap.pending_placement(&operation, &snapshot).unwrap();
    placement
        .copy(&snapshot, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let handoff = snapshot
        .prepare_control_handoff(&crate::storage::test_support::never_cancelled)
        .unwrap();
    placement
        .install_history(&handoff, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let before = std::fs::read(target.join("meetings.sqlite3")).unwrap();
    let registry_before = std::fs::read(target.join(".mon-scratch.sqlite3")).unwrap();
    let report = placement
        .inspect_deletion_handoff(&handoff, &crate::storage::test_support::never_cancelled)
        .unwrap();
    report.require_clean().unwrap();
    assert_eq!(
        std::fs::read(target.join("meetings.sqlite3")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read(target.join(".mon-scratch.sqlite3")).unwrap(),
        registry_before
    );
    assert_eq!(bootstrap.view().unwrap().meeting_root, storage.root());
    report
}

pub(crate) fn synthetic_keep_meeting(storage: &crate::storage::Storage, meeting: &str) -> String {
    let lease = crate::analysis_worker::AnalysisController::default()
        .begin_data_maintenance(false, false, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let census = super::super::super::files::Census::capture(
        storage,
        meeting,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    super::super::super::intent::prepare(
        storage,
        &operation,
        &census,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let mut pending = super::super::super::operations::Prepared::pending(
        storage,
        &operation,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(
        pending
            .keep(storage, &lease, &pending.preview().confirmation_id, &|| {
                false
            })
            .unwrap()
            .retained
    );
    operation
}
