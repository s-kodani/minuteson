//! Model reappearance after a real owned move; no model engine is executed.
use super::*;
use crate::storage::deletion::{models, relocation::receiver::synthetic_consent_record};
use models::intent::removal;

fn fixture() -> (NativeFixture, String, PathBuf) {
    let mut f = NativeFixture::new(false, false);
    let (op, file) = synthetic_model(&f, true);
    f.select();
    // Complete the first owned activation before later legitimate changes.
    let (b, storage) = f.open();
    assert!(!storage.data_write_blocked());
    drop(storage);
    drop(b);
    (f, op, file)
}
fn reappear(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, b"SYNTHETIC REAPPEARED MODEL").unwrap();
}
fn owner(storage: &Storage, op: &str) -> mon_admission::data_maintenance::DataMaintenanceLease {
    Admission::default()
        .begin_model_deletion_maintenance(
            storage,
            op,
            false,
            false,
            &crate::test_support::never_cancelled,
        )
        .unwrap()
}

#[test]
fn model_relocated_reappearance_blocks_writes_and_keeps_new_files_and_record() {
    let (f, op, file) = fixture();
    reappear(&file);
    let unknown = file.with_file_name("unknown.bin");
    std::fs::write(&unknown, b"NEW UNKNOWN MODEL BODY").unwrap();
    let neighbor = file
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("unrelated-model");
    std::fs::create_dir(&neighbor).unwrap();
    std::fs::write(neighbor.join("KEEP"), b"NEIGHBOR KEEP").unwrap();
    let (b, storage) = f.open();
    assert!(storage.data_write_blocked());
    let old = synthetic_consent_record(&storage, &op);
    let audio = f.live_record(&storage);
    let lease = owner(&storage, &op);
    assert!(removal::run(&storage, &op, &lease, &crate::test_support::never_cancelled).is_err());
    let p = models::operations::Prepared::pending(
        &storage,
        b.models_root_for_test(),
        &op,
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    assert!(!p.preview().execute_allowed && !p.preview().reconfirmation_allowed);
    assert!(file.exists() && unknown.exists());
    assert_eq!(
        std::fs::read(neighbor.join("KEEP")).unwrap(),
        b"NEIGHBOR KEEP"
    );
    assert_eq!(synthetic_consent_record(&storage, &op), old);
    assert_eq!(f.live_record(&storage), audio);
    assert!(storage.create_meeting("MUST STAY FENCED").is_err());
}

#[test]
fn model_relocated_unowned_database_copy_never_gets_execution() {
    let (f, op, file) = fixture();
    reappear(&file);
    let root = f
        ._base
        .path()
        .canonicalize()
        .unwrap()
        .join("unowned-model-copy");
    std::fs::create_dir(&root).unwrap();
    std::fs::copy(
        f.target.join("meetings.sqlite3"),
        root.join("meetings.sqlite3"),
    )
    .unwrap();
    let storage = Storage::open(root).unwrap();
    assert!(storage.data_write_blocked());
    let old = synthetic_consent_record(&storage, &op);
    assert!(Admission::default()
        .begin_model_deletion_maintenance(
            &storage,
            &op,
            false,
            false,
            &crate::test_support::never_cancelled
        )
        .is_err());
    let lease = Admission::default()
        .begin_model_deletion(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    assert!(removal::run(&storage, &op, &lease, &crate::test_support::never_cancelled).is_err());
    assert_eq!(synthetic_consent_record(&storage, &op), old);
    assert!(file.exists());
}

#[test]
fn model_relocated_linked_model_never_adopts_external_body() {
    let (f, op, file) = fixture();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let external = f
        ._base
        .path()
        .canonicalize()
        .unwrap()
        .join("external-model.bin");
    std::fs::write(&external, b"EXTERNAL KEEP").unwrap();
    symlink(&external, &file).unwrap();
    let (b, storage) = f.open();
    let old = synthetic_consent_record(&storage, &op);
    let lease = owner(&storage, &op);
    let p = models::operations::Prepared::pending(
        &storage,
        b.models_root_for_test(),
        &op,
        &lease,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    assert!(!p.preview().execute_allowed && !p.preview().reconfirmation_allowed);
    assert_eq!(synthetic_consent_record(&storage, &op), old);
    assert_eq!(std::fs::read(&external).unwrap(), b"EXTERNAL KEEP");
}
