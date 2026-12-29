//! Synthetic staging folders only; nothing is downloaded or executed.
use super::archive_reuse_tests::{acquire, archive, recipe, ARCHIVE_URL};
use super::*;

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn never() -> bool {
    false
}

#[test]
fn an_interrupted_download_goes_and_a_completed_one_keeps_its_reusable_archive() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap().join("downloads");
    let archive = archive();
    let (complete, interrupted, empty) = (id(), id(), id());
    let normal = recipe(false, &archive);
    acquire(&root, &complete, &normal, &archive, true);
    acquire(&root, &interrupted, &normal, &archive, true);
    std::fs::remove_file(root.join(&interrupted).join(COMPLETE)).unwrap();
    std::fs::create_dir(root.join(&empty)).unwrap();
    // Names that this app does not give its operations are left alone.
    std::fs::create_dir(root.join("notes")).unwrap();
    std::fs::write(root.join("notes.txt"), b"kept").unwrap();

    assert_eq!(leftovers::remove(&root, &|| true).unwrap(), 0);
    assert!(root.join(&interrupted).exists());
    assert_eq!(leftovers::remove(&root, &never).unwrap(), 2);
    assert!(!root.join(&interrupted).exists() && !root.join(&empty).exists());
    assert!(root.join("notes").exists() && root.join("notes.txt").exists());
    let read = readback(&root, &complete, &normal.hash().unwrap(), &never).unwrap();
    assert_eq!(read.state, "complete");
    drop(read);
    assert_eq!(leftovers::remove(&root, &never).unwrap(), 0);
    // The other variant still takes the shared archive from the completed one.
    let (_, fetched, _) = acquire(&root, &id(), &recipe(true, &archive), &archive, false);
    assert_eq!(fetched, 0);
}

#[test]
fn only_the_copy_of_an_archive_carried_by_the_app_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap().join("downloads");
    let archive = archive();
    let operation = id();
    acquire(&root, &operation, &recipe(false, &archive), &archive, true);
    let directory = root.join(&operation);
    let copy = directory.join("archives/source-0.tar");
    assert_eq!(std::fs::read(&copy).unwrap(), archive);
    let intent = std::fs::read_to_string(directory.join(INTENT)).unwrap();
    std::fs::write(
        directory.join(INTENT),
        intent.replace(ARCHIVE_URL, crate::model_download_recipe::BUNDLED_WINDOWS),
    )
    .unwrap();
    assert_eq!(leftovers::remove(&root, &never).unwrap(), 1);
    assert!(!copy.exists());
    assert!(directory.join(COMPLETE).exists());
    assert!(directory.join("payload/bin/engine").exists());
    assert_eq!(leftovers::remove(&root, &never).unwrap(), 0);
}

#[test]
fn a_missing_download_folder_has_nothing_to_remove() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(
        leftovers::remove(&root.path().join("model-downloads"), &never).unwrap(),
        0
    );
}
