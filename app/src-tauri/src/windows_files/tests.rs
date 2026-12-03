use super::*;
#[test]
fn windows_model_placement_records_actual_namespace_guarantee_and_private_acl() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("private-models");
    let directory = crate::model_placement::fs::Directory::root(&root).unwrap();
    assert!(security_metadata(&directory_for_test(&root)).unwrap().1);
    let (file, parent) = directory.create("nested/receipt.json").unwrap();
    use std::io::Write;
    (&file).write_all(b"flushed payload").unwrap();
    file.sync_all().unwrap();
    assert!(security_metadata(&file).unwrap().1);
    assert!(matches!(
        parent.sync_namespace().unwrap(),
        mon_native::durability::NamespaceDurability::Flushed
            | mon_native::durability::NamespaceDurability::RestartRecoverable
    ));
}
fn directory_for_test(path: &std::path::Path) -> std::fs::File {
    directory(path).unwrap()
}
#[test]
fn private_root_reopen_keeps_descendant_change_proofs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    set_private(&root).unwrap();
    let path = root.join("retained-proof.json");
    std::fs::write(&path, b"retained").unwrap();
    let before = crate::audio::reuse::stamp(&crate::native_fs::symlink_metadata(&path).unwrap());
    set_private(&root).unwrap();
    set_private(&root).unwrap();
    assert_eq!(
        crate::audio::reuse::stamp(&crate::native_fs::symlink_metadata(&path).unwrap()),
        before
    );
}
#[test]
fn windows_parity_private_files_retain_sqlite_writes_and_reject_public_acl() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("owned.sqlite3");
    std::fs::write(&path, b"").unwrap();
    set_private(&path).unwrap();
    assert_eq!(
        security_metadata(&open_metadata(&path).unwrap()).unwrap(),
        (current_owner().unwrap(), true)
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE v(value); INSERT INTO v VALUES(1);")
        .unwrap();
    let held = open_metadata(&path).unwrap();
    db.execute_batch("INSERT INTO v VALUES(2);").unwrap();
    assert_eq!(Identity::file(&held).unwrap(), Identity::at(&path).unwrap());
}

#[test]
fn model_inspection_refuses_hardlinked_bundled_assets_as_user_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = root.join("runtime");
    std::fs::create_dir(&source).unwrap();
    let asset = source.join("catalog.json");
    std::fs::write(&asset, b"bundled catalog").unwrap();
    std::fs::hard_link(&asset, root.join("shared-by-another-package")).unwrap();
    assert!(crate::model_inspection::Source::open(&source, "catalog.json").is_err());
}
