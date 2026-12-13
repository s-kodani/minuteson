//! Helpers that tests share so that they run the same way on every operating system.
//! Only tests use them: the module exists for this crate's tests and for the crates
//! whose dev-dependencies enable `test-support`.
use std::path::Path;
use std::process::ExitStatus;

/// The exit code a process killed by [`kill_self`] reports on Windows. Unix reports the signal.
#[cfg(windows)]
pub const KILLED_EXIT_CODE: u32 = 0x4B49_4C4C;

/// Run `rewrite`, which rewrites `path` without changing its length, then make
/// the change visible through the modification time. The checks under test
/// compare the identity, length and modification time, and NTFS stamps the
/// time only on the system clock tick (1 to 15.6 ms), so a rewrite made soon
/// after the file was written can land in the same tick and keep the old time.
/// Move the time two seconds after the original instead of waiting for the
/// clock, which would depend on timing. Never move it earlier: on macOS (APFS)
/// a modified time before the creation time also moves the creation time back,
/// which changes the file identity that callers compare.
pub fn rewrite_with_distinct_modified(path: &Path, rewrite: impl FnOnce()) {
    let before = std::fs::metadata(path).unwrap().modified().unwrap();
    rewrite();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new().set_modified(before + std::time::Duration::from_secs(2)),
        )
        .unwrap();
    assert_ne!(
        std::fs::metadata(path).unwrap().modified().unwrap(),
        before,
        "{}",
        path.display()
    );
}

/// The physical path of a temporary directory. Windows paths stay ordinary absolute paths: the
/// product never receives the `\?\` form that `canonicalize` produces there, and a test that
/// compares paths would otherwise differ only by that prefix.
pub fn physical_path(path: impl AsRef<Path>) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        path.as_ref().canonicalize().unwrap()
    }
    #[cfg(windows)]
    {
        path.as_ref().to_path_buf()
    }
}

/// A relative path spelled with `/`, the form the storage records keep on every platform.
pub fn slash(path: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(path.to_str().unwrap().replace('\\', "/"))
}

/// Create a symbolic link at `link` to `target`; returns false when the test must stop.
///
/// Windows needs a privilege (Developer Mode or an elevated process) to create a
/// symbolic link. GitHub-hosted runners have it, and CI (`CI` is set) fails without it.
/// A developer machine without it links a directory with a junction, which the product
/// refuses in the same way as any reparse point, and skips a test that needs a file link.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> bool {
    let (target, link) = (target.as_ref(), link.as_ref());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).unwrap();
        true
    }
    #[cfg(windows)]
    {
        let resolved = link
            .parent()
            .map_or_else(|| target.to_path_buf(), |parent| parent.join(target));
        let result = if resolved.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        match result {
            Ok(()) => true,
            Err(error)
                if error.raw_os_error() == Some(1314) && std::env::var_os("CI").is_none() =>
            {
                if resolved.is_dir() && junction(&resolved, link) {
                    return true;
                }
                eprintln!("Skipped: creating a file symbolic link needs Windows Developer Mode or elevation");
                false
            }
            Err(error) => panic!(
                "could not create the test symlink {}: {error}",
                link.display()
            ),
        }
    }
}

/// Create a symbolic link or end the test: `symlink_or_return!(target, link);`.
#[macro_export]
macro_rules! symlink_or_return {
    ($target:expr, $link:expr) => {
        if !$crate::test_support::symlink($target, $link) {
            return;
        }
    };
}

/// Make `path` private to its owner: the Unix mode `unix_mode`, or an owner-only ACL on Windows.
pub fn set_private(path: &Path, unix_mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(unix_mode)).unwrap();
    }
    #[cfg(windows)]
    {
        let _ = unix_mode;
        crate::windows_files::set_private(path).unwrap();
    }
}

/// A temporary directory closed to other users, like a recording folder in the product.
/// On Windows, files created inside it inherit that ACL.
pub fn private_tempdir() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    set_private(temp.path(), 0o700);
    temp
}

/// Open `path` to other users: group and other read bits on Unix, an `Everyone` read grant on
/// Windows. `set_private` closes it again.
pub fn share_with_others(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(permissions.mode() | 0o044);
        std::fs::set_permissions(path, permissions).unwrap();
    }
    #[cfg(windows)]
    grant_everyone(path, "(R)");
}

/// Let other users change `path`: group and other write bits on Unix, an `Everyone` write grant
/// on Windows.
pub fn share_writing_with_others(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(permissions.mode() | 0o022);
        std::fs::set_permissions(path, permissions).unwrap();
    }
    #[cfg(windows)]
    grant_everyone(path, "(W)");
}

/// Add an `Everyone` entry in `icacls` notation; `(OI)(CI)` makes the folder's content inherit it.
#[cfg(windows)]
pub fn grant_everyone(path: &Path, rights: &str) {
    // icacls does not accept the extended-length form that canonicalize returns.
    let shown = path.to_string_lossy();
    let output = std::process::Command::new("icacls.exe")
        .arg(shown.strip_prefix(r"\\?\").unwrap_or(&shown))
        .args(["/grant", &format!("*S-1-1-0:{rights}")])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Assert that `path` is private to its owner: exactly the Unix mode `unix_mode`, or an
/// owner-only ACL on Windows.
pub fn assert_private(path: &Path, unix_mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            unix_mode,
            "{}",
            path.display()
        );
    }
    #[cfg(windows)]
    {
        let _ = unix_mode;
        let file = crate::windows_files::open_metadata(path).unwrap();
        let (_, private) = crate::windows_files::security_metadata(&file).unwrap();
        assert!(private, "{} is not private to its owner", path.display());
    }
}

/// Rename `from` to `to` to substitute it during a test. Windows keeps a handle to an open
/// database or storage root and refuses to rename it; that refusal is the protection the
/// substitution tests probe, so the test ends. Returns whether the rename happened.
pub fn rename_substitution(from: impl AsRef<Path>, to: impl AsRef<Path>) -> bool {
    match std::fs::rename(from.as_ref(), to.as_ref()) {
        Ok(()) => true,
        #[cfg(windows)]
        Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => false,
        Err(error) => panic!("could not rename {}: {error}", from.as_ref().display()),
    }
}

/// Assert that no other user can access `path`: no group or other permission bits on Unix,
/// an owner-only ACL on Windows.
pub fn assert_owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o077,
            0,
            "{}",
            path.display()
        );
    }
    #[cfg(windows)]
    assert_private(path, 0);
}

/// A directory junction needs no privilege; `mklink /J` creates it.
#[cfg(windows)]
fn junction(target: &Path, link: &Path) -> bool {
    std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Whether the process `pid` still exists (and has not been reaped).
pub fn process_exists(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
        alive || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut code = 0;
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) } != 0;
        unsafe { CloseHandle(handle) };
        ok && code == STILL_ACTIVE as u32
    }
}

/// End this process at once without running destructors, like `kill -9`.
pub fn kill_self() -> ! {
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(libc::getpid(), libc::SIGKILL);
        }
        unreachable!("SIGKILL unexpectedly returned");
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        unsafe {
            TerminateProcess(GetCurrentProcess(), KILLED_EXIT_CODE);
        }
        unreachable!("TerminateProcess unexpectedly returned");
    }
}

/// Whether `status` is that of a process ended by [`kill_self`] or `Child::kill`.
pub fn was_killed(status: ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGKILL)
    }
    #[cfg(windows)]
    {
        // `Child::kill` terminates the process with exit code 1 on Windows.
        matches!(status.code(), Some(1)) || status.code() == Some(KILLED_EXIT_CODE as i32)
    }
}
