//! Test-only way to move a file's change time (Unix ctime, NTFS ChangeTime)
//! without touching its content, length or modification time.
//!
//! Product code never compares change times: they also move when only
//! permissions or extended attributes change (for example Windows Smart App
//! Control's `$KERNEL.SMARTLOCKER.ORIGINCLAIM`), so they say nothing about
//! the content. Tests use [`advance`] to prove that such a file is still
//! accepted.
use std::path::Path;
use std::time::Duration;

/// Change time as `(seconds, nanoseconds)`. Test assertions only.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place that reads a change time: tests prove it does not matter"
)]
pub fn read(path: &Path) -> (i64, i64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(path).unwrap();
        (metadata.ctime(), metadata.ctime_nsec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
        };
        let file = std::fs::File::open(path).unwrap();
        let mut basic = FILE_BASIC_INFO::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                &mut basic as *mut _ as *mut _,
                std::mem::size_of_val(&basic) as u32,
            )
        };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        (
            basic.ChangeTime / 10_000_000,
            (basic.ChangeTime % 10_000_000) * 100,
        )
    }
}

/// Move only the change time of `path`, using the standard library: toggle the
/// file's permissions (the read-only attribute on Windows, an execute bit on
/// Unix) and restore them. Asserts that the change time moved and that the
/// length and modification time did not.
pub fn advance(path: &Path) {
    let before = read(path);
    let metadata = std::fs::metadata(path).unwrap();
    let (len, modified) = (metadata.len(), metadata.modified().unwrap());
    // Leave the coarse clock tick of the original change time.
    std::thread::sleep(Duration::from_millis(50));
    let original = metadata.permissions();
    #[cfg(unix)]
    let toggled = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(original.mode() ^ 0o100)
    };
    #[cfg(windows)]
    let toggled = {
        let mut toggled = original.clone();
        toggled.set_readonly(!original.readonly());
        toggled
    };
    std::fs::set_permissions(path, toggled).unwrap();
    std::fs::set_permissions(path, original).unwrap();
    let after = std::fs::metadata(path).unwrap();
    assert_ne!(before, read(path), "change time must move");
    assert_eq!(len, after.len(), "length must not move");
    assert_eq!(modified, after.modified().unwrap(), "mtime must not move");
}
