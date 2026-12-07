use super::*;

#[test]
fn inherited_private_acl_binds_children_to_the_user_and_rejects_public_grants() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    set_private(&root).unwrap();
    let path = root.join("inherited.txt");
    std::fs::write(&path, b"private payload").unwrap();
    // Do not call set_private on the child: deny-sharing leases and SQLite
    // files must be able to rely on the verified parent's inherited DACL.
    assert_eq!(
        security_metadata(&open_metadata(&path).unwrap()).unwrap(),
        (current_owner().unwrap(), true)
    );
    let result = std::process::Command::new("icacls.exe")
        .arg(&path)
        .args(["/grant", "*S-1-1-0:(F)"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!security_metadata(&open_metadata(&path).unwrap()).unwrap().1);
}
#[test]
fn only_rights_that_change_an_object_count_as_others_writing() {
    let temp = crate::test_support::private_tempdir();
    let inspect = |rights: &str| {
        let path = temp
            .path()
            .join(format!("file-{}", rights.trim_matches(['(', ')'])));
        std::fs::write(&path, b"public download").unwrap();
        crate::test_support::grant_everyone(&path, rights);
        let metadata = crate::fs::symlink_metadata(&path).unwrap();
        assert_ne!(metadata.mode() & 0o077, 0, "{rights} is not private");
        crate::fs::others_can_write(&metadata)
    };
    for rights in [
        "(R)", "(RX)", "(RD)", "(RA)", "(REA)", "(RC)", "(GR)", "(GE)",
    ] {
        assert!(!inspect(rights), "{rights}");
    }
    for rights in [
        "(W)", "(M)", "(F)", "(WD)", "(AD)", "(WEA)", "(WA)", "(DC)", "(DE)", "(WDAC)", "(WO)",
        "(GW)", "(GA)",
    ] {
        assert!(inspect(rights), "{rights}");
    }
}
#[test]
fn windows_parity_exact_identity_removal_preserves_replacements_and_hardlinks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("owned");
    std::fs::write(&path, b"first").unwrap();
    let old = Identity::at(&path).unwrap();
    std::fs::rename(&path, root.join("retained")).unwrap();
    std::fs::write(&path, b"second").unwrap();
    assert!(remove_owned(&path, &old, false).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    let next = Identity::at(&path).unwrap();
    std::fs::hard_link(&path, root.join("alias")).unwrap();
    assert!(remove_owned(&path, &next, false).is_err());
    std::fs::remove_file(root.join("alias")).unwrap();
    remove_owned(&path, &next, false).unwrap();
    assert!(!path.exists());
    assert_eq!(std::fs::read(root.join("retained")).unwrap(), b"first");
}

#[test]
fn bundled_msix_hardlinks_are_limited_to_the_current_package_and_pin_parents() {
    use std::io::Read;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let package = root.join("package");
    std::fs::create_dir_all(package.join("runtime")).unwrap();
    let asset = package.join("runtime").join("catalog.json");
    std::fs::write(&asset, b"bundled catalog").unwrap();
    std::fs::hard_link(&asset, root.join("shared-by-another-package")).unwrap();
    assert!(read(&asset, false).is_err());
    let (mut file, pins) = read_bundled_in_package(&asset, Some(&package)).unwrap();
    assert_eq!(identity(&file).unwrap().2, 2);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"bundled catalog");
    assert_eq!(pins.len(), 2);
    assert!(OpenOptions::new().write(true).open(&asset).is_err());
    assert!(std::fs::rename(package.join("runtime"), package.join("moved")).is_err());
    assert!(read_bundled_in_package(&asset, None).is_err());
    // No public entry point accepts the test's simulated package root.
    if current_package_path().unwrap().is_none() {
        assert!(read_bundled(&asset).is_err());
    }
}

#[test]
fn bundled_msix_reads_reject_outside_sibling_and_traversal_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let package = root.join("package");
    std::fs::create_dir(&package).unwrap();
    let single = package.join("single.json");
    std::fs::write(&single, b"single").unwrap();
    assert!(read_bundled_in_package(&single, Some(&package)).is_ok());
    assert!(read_bundled_in_package(&single, None).is_ok());
    let sibling = root.join("package-other");
    std::fs::create_dir(&sibling).unwrap();
    let outside = sibling.join("outside.json");
    std::fs::write(&outside, b"outside").unwrap();
    std::fs::hard_link(&outside, package.join("shared.json")).unwrap();
    assert!(read_bundled_in_package(&outside, Some(&package)).is_err());
    assert!(read_bundled_in_package(
        &package
            .join("..")
            .join("package-other")
            .join("outside.json"),
        Some(&package)
    )
    .is_err());
    assert!(read_bundled_in_package(Path::new("single.json"), Some(&package)).is_err());
    assert!(read_bundled_in_package(&package, Some(&package)).is_err());
}

#[test]
fn bundled_msix_reads_reject_reparse_files_and_parents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let package = root.join("package");
    std::fs::create_dir_all(package.join("real")).unwrap();
    let asset = package.join("real").join("catalog.json");
    std::fs::write(&asset, b"catalog").unwrap();
    let leaf_link = package.join("linked.json");
    if let Err(error) = std::os::windows::fs::symlink_file(&asset, &leaf_link) {
        if error.raw_os_error() == Some(1314) {
            eprintln!("Windows developer mode/symlink privilege is unavailable");
            return;
        }
        panic!("could not create test symlink: {error}");
    }
    assert!(read_bundled_in_package(&leaf_link, Some(&package)).is_err());
    let parent_link = package.join("linked-parent");
    std::os::windows::fs::symlink_dir(package.join("real"), &parent_link).unwrap();
    assert!(read_bundled_in_package(&parent_link.join("catalog.json"), Some(&package)).is_err());
    let root_link = root.join("linked-package");
    std::os::windows::fs::symlink_dir(&package, &root_link).unwrap();
    assert!(read_bundled_in_package(
        &root_link.join("real").join("catalog.json"),
        Some(&root_link)
    )
    .is_err());
}
