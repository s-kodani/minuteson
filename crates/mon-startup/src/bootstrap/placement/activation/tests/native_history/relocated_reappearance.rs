//! Reappearance after a real owned move and cold bootstrap. The moved
//! completion record never grants deletion of what appeared afterwards.
use super::*;

fn immutable(storage: &Storage, operation: &str) -> String {
    crate::storage::deletion::relocation::receiver::synthetic_consent_record(storage, operation)
}
fn fixture() -> NativeFixture {
    let mut f = NativeFixture::new(false, true);
    f.select();
    // First admission still verifies the actual immutable placement image.
    let (b, storage) = f.open();
    assert!(!storage.data_write_blocked());
    drop(storage);
    drop(b);
    f
}
fn reappear(f: &NativeFixture) -> (PathBuf, PathBuf) {
    let relative = format!("meetings/{}/reappeared.bin", f.meeting);
    let target = f.target.join(&relative);
    let original = f.legacy.join(relative);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::create_dir_all(original.parent().unwrap()).unwrap();
    std::fs::write(&target, b"CURRENT UNKNOWN BODY").unwrap();
    std::fs::write(&original, b"ORIGINAL ROOT MUST REMAIN").unwrap();
    (target, original)
}

#[test]
fn deletion_relocated_reappearance_blocks_writes_and_keeps_both_roots_and_record() {
    let f = fixture();
    let (target, original) = reappear(&f);
    let (_b, storage) = f.open();
    let operation = f.full_deletion.as_deref().unwrap();
    let old = immutable(&storage, operation);
    let old_audio = f.live_record(&storage);
    assert!(storage.data_write_blocked());
    let mut p =
        operations::Prepared::pending(&storage, operation, &crate::test_support::never_cancelled)
            .unwrap();
    let preview = p.preview();
    assert!(!preview.execute_allowed && !preview.reconfirmation_allowed);
    assert!(preview.row_phase_committed && !preview.keep_allowed);
    let lease = Admission::default()
        .begin_deletion_maintenance(
            &storage,
            operation,
            false,
            false,
            &crate::test_support::never_cancelled,
        )
        .unwrap();
    assert!(p
        .execute(
            &storage,
            &lease,
            &preview.confirmation_id,
            true,
            &crate::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"CURRENT UNKNOWN BODY");
    assert_eq!(
        std::fs::read(&original).unwrap(),
        b"ORIGINAL ROOT MUST REMAIN"
    );
    assert_eq!(immutable(&storage, operation), old);
    assert_eq!(f.live_record(&storage), old_audio);
    assert!(storage.create_meeting("MUST STAY FENCED").is_err());
}

#[test]
fn deletion_relocated_unowned_database_copy_has_no_review_or_delete_admission() {
    let f = fixture();
    let operation = f.full_deletion.as_deref().unwrap();
    let root = f._base.path().canonicalize().unwrap().join("unowned-copy");
    std::fs::create_dir(&root).unwrap();
    std::fs::copy(
        f.target.join("meetings.sqlite3"),
        root.join("meetings.sqlite3"),
    )
    .unwrap();
    let file = root.join(format!("meetings/{}/unowned.bin", f.meeting));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"UNOWNED COPY MUST REMAIN").unwrap();
    let storage = Storage::open(root).unwrap();
    assert!(storage.data_write_blocked());
    let old = immutable(&storage, operation);
    assert!(operations::Prepared::pending(
        &storage,
        operation,
        &crate::test_support::never_cancelled
    )
    .is_err());
    let controller = Admission::default();
    assert!(controller
        .begin_deletion_maintenance(
            &storage,
            operation,
            false,
            false,
            &crate::test_support::never_cancelled
        )
        .is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"UNOWNED COPY MUST REMAIN");
    assert_eq!(immutable(&storage, operation), old);
}

#[test]
fn deletion_relocated_external_link_is_never_censused_or_adopted() {
    let f = fixture();
    let operation = f.full_deletion.as_deref().unwrap();
    let external = f._base.path().canonicalize().unwrap().join("outside.bin");
    std::fs::write(&external, b"EXTERNAL BODY MUST REMAIN").unwrap();
    let link = f.target.join(format!("meetings/{}/linked.bin", f.meeting));
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(&external, &link).unwrap();
    let (_b, storage) = f.open();
    let old = immutable(&storage, operation);
    assert!(storage.data_write_blocked());
    let mut p =
        operations::Prepared::pending(&storage, operation, &crate::test_support::never_cancelled)
            .unwrap();
    assert!(!p.preview().execute_allowed && !p.preview().reconfirmation_allowed);
    let controller = Admission::default();
    let lease = controller
        .begin_deletion_maintenance(
            &storage,
            operation,
            false,
            false,
            &crate::test_support::never_cancelled,
        )
        .unwrap();
    assert!(p
        .execute(
            &storage,
            &lease,
            &p.preview().confirmation_id,
            true,
            &crate::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert_eq!(immutable(&storage, operation), old);
    assert!(std::fs::symlink_metadata(link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        std::fs::read(external).unwrap(),
        b"EXTERNAL BODY MUST REMAIN"
    );
}
