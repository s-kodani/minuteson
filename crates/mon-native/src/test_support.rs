//! Helpers that tests share so that they run the same way on every operating system.
//! Only tests use them: the module exists for this crate's tests and for the crates
//! whose dev-dependencies enable `test-support`.
use std::path::Path;
use std::process::ExitStatus;

/// The exit code a process killed by [`kill_self`] reports on Windows. Unix reports the signal.
#[cfg(windows)]
pub const KILLED_EXIT_CODE: u32 = 0x4B49_4C4C;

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

/// End a child at once, like `kill -9`; on Windows it reports [`KILLED_EXIT_CODE`].
pub fn kill_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    child.kill().unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::TerminateProcess;
        assert_ne!(
            unsafe { TerminateProcess(child.as_raw_handle(), KILLED_EXIT_CODE) },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
    }
}

/// Whether `status` is that of a process ended by [`kill_self`] or [`kill_child`].
pub fn was_killed(status: ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGKILL)
    }
    #[cfg(windows)]
    {
        status.code() == Some(KILLED_EXIT_CODE as i32)
    }
}
