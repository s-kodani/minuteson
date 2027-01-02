//! Production folder confirmation/publication, crash recovery and admission.
use super::*;
use crate::storage::deletion::relocation::receiver::{
    synthetic_all_deletion_evidence as evidence, synthetic_keep_meeting as keep,
};

fn mixed(completed_model: bool) -> (NativeFixture, PathBuf) {
    let f = NativeFixture::new(false, false);
    let storage = f.storage.as_ref().unwrap();
    let archive = f._base.path().join("cutover.monbackup");
    storage
        .create_backup_archive(&archive, &crate::test_support::never_cancelled)
        .unwrap();
    let restore = storage
        .prepare_additive_restore(&archive, &crate::test_support::never_cancelled, &|_| {})
        .unwrap();
    let restored = restore
        .publish(
            storage,
            &restore.preview().confirmation_id,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap()
        .meeting_ids[0]
        .clone();
    drop(restore);
    keep(storage, &restored);
    let mut full = operations::Prepared::fresh_directory(
        storage,
        &restored,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    let lease = Admission::default()
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    assert!(
        full.execute(
            storage,
            &lease,
            &full.preview().confirmation_id,
            true,
            &crate::test_support::never_cancelled,
            &|_| {}
        )
        .unwrap()
        .deleted
    );
    drop(lease);
    keep(storage, &f.meeting);
    let (_, model) = synthetic_model(&f, completed_model);
    (f, model)
}

#[test]
fn deletion_cutover_public_folder_mixed_history_stale_command_refusal_and_repeat_move() {
    for completed_model in [false, true] {
        let (mut f, model) = mixed(completed_model);
        let b = f.bootstrap.as_ref().unwrap();
        let storage = f.storage.as_ref().unwrap();
        let original = evidence(storage);
        let old = storage.root().to_owned();
        let mut prepared = b
            .prepare_move(
                storage,
                f._base.path(),
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap();
        let view = prepared.preview();
        assert!(!view.destination.exists());
        let result = prepared
            .publish(
                b,
                storage,
                &view.confirmation_id,
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap();
        assert!(result.restart_required && storage.restart_required());
        assert_eq!(result.destination, view.destination);
        assert_eq!(b.view().unwrap().active_meeting_root, old);
        assert!(storage
            .create_meeting("OLD WRITES MUST STAY RETIRED")
            .is_err());
        assert_eq!(evidence(storage), original);
        // The controller can replay its receipt, but a retired lower-level
        // folder command must never create another copy or publish again.
        let config = std::fs::read(f.config.join(NAME)).unwrap();
        assert!(prepared
            .publish(
                b,
                storage,
                &view.confirmation_id,
                &crate::test_support::never_cancelled,
                &|_| {}
            )
            .is_err());
        assert_eq!(std::fs::read(f.config.join(NAME)).unwrap(), config);
        drop(prepared);
        drop(f.storage.take());
        drop(f.bootstrap.take());
        let (b, storage) = f.open();
        assert_eq!(storage.root(), result.destination);
        assert!(!storage.data_write_blocked());
        assert_eq!(evidence(&storage), original);
        assert_eq!(model.exists(), !completed_model);
        assert!(storage.get_meeting(&f.meeting).unwrap().is_some());
        storage
            .create_meeting("CURRENT WRITES AFTER OWNED ADMISSION")
            .unwrap();
        let next = f._base.path().join("next-public");
        std::fs::create_dir(&next).unwrap();
        let mut again = b
            .prepare_move(
                &storage,
                &next,
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap();
        let second = again
            .publish(
                &b,
                &storage,
                &again.preview().confirmation_id,
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap();
        drop(again);
        drop(storage);
        drop(b);
        for _ in 0..2 {
            let (b, storage) = f.open();
            assert_eq!(storage.root(), second.destination);
            assert!(!storage.data_write_blocked());
            assert_eq!(evidence(&storage), original);
            assert_eq!(model.exists(), !completed_model);
            assert!(old.join("meetings.sqlite3").exists());
            drop(storage);
            drop(b);
        }
    }
}

#[test]
fn deletion_cutover_cold_start_opens_legacy_activation_with_mixed_history() {
    for completed_model in [false, true] {
        let (mut f, model) = mixed(completed_model);
        let original = evidence(f.storage.as_ref().unwrap());
        let old = f.storage.as_ref().unwrap().root().to_owned();
        f.select();
        for _ in 0..2 {
            let (b, storage) = f.open();
            assert_eq!(storage.root(), f.target);
            assert!(!storage.data_write_blocked());
            assert_eq!(evidence(&storage), original);
            assert_eq!(model.exists(), !completed_model);
            assert!(old.join("meetings.sqlite3").exists());
            storage
                .create_meeting("WRITABLE AFTER LEGACY ADMISSION")
                .unwrap();
            drop(storage);
            drop(b);
        }
    }
}
