use mon_startup::bootstrap::recovery::fixture::{copy_tree, Fixture};

#[test]
fn completed_deletion_stays_completed_after_copy_without_fencing_normal_use() {
    let f = Fixture::new();
    let (b, s) = f.start();
    let deleted = s.create_meeting("削除済み").unwrap();
    let kept = s.create_meeting("残す会議").unwrap();
    let analysis = crate::analysis_worker::AnalysisController::default();
    let lease = analysis
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    let mut prepared = crate::storage::deletion::operations::Prepared::fresh(
        &s,
        &deleted.id,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    let preview = prepared.preview();
    let receipt = prepared
        .execute(
            &s,
            &lease,
            &preview.confirmation_id,
            false,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.deleted);
    drop(prepared);
    drop(lease);
    let root = b.root().to_owned();
    drop(s);
    drop(b);
    let old = f.data.join("before-copy");
    std::fs::rename(&root, &old).unwrap();
    copy_tree(&old, &root);
    let (b, s) = f.start();
    assert_eq!(s.list_meetings().unwrap(), vec![kept]);
    assert!(!s.data_write_blocked());
    assert!(
        !b.recovery_view_for_storage(&s)
            .unwrap()
            .unwrap()
            .review_required
    );
}
