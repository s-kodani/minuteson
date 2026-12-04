use super::*;
use std::os::unix::fs::symlink;

#[test]
fn descriptor_relative_creation_rejects_leaf_parent_substitution_and_existing_files() {
    let parent = tempfile::tempdir().unwrap();
    let root = fs::Directory::root(&parent.path().join("models")).unwrap();
    let package = root.child(&uuid::Uuid::new_v4().to_string(), true).unwrap();
    let external = tempfile::tempdir().unwrap();
    symlink(external.path(), package.path().join("weights")).unwrap();
    assert!(package.create("weights/new.bin").is_err());
    assert!(!external.path().join("new.bin").exists());
    let (mut file, dir) = package.create("existing.bin").unwrap();
    file.write_all(b"original").unwrap();
    file.sync_all().unwrap();
    dir.sync().unwrap();
    assert!(package.create("existing.bin").is_err());
    assert_eq!(
        std::fs::read(package.path().join("existing.bin")).unwrap(),
        b"original"
    );
    let moved = parent.path().join("moved-models");
    std::fs::rename(root.path(), &moved).unwrap();
    symlink(external.path(), root.path()).unwrap();
    assert!(root.child("new-child", true).is_err());
    assert!(!external.path().join("new-child").exists());
}
