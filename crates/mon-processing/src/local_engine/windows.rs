pub use mon_native::windows_job::initialize;
pub(super) use mon_native::windows_job::Job;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_engine::{ManagedChild, OwnedCommand};
    use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_SYNCHRONIZE,
    };

    fn fixture_command(directory: &Path, mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "local_engine::windows::tests::process_fixture",
                "--ignored",
            ])
            .env("MON_WINDOWS_JOB_FIXTURE", mode)
            .env("MON_WINDOWS_JOB_DIRECTORY", directory)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    fn wait_for(path: &Path) {
        let start = Instant::now();
        while !path.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "fixture did not publish {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn descendant(directory: &Path) -> OwnedHandle {
        let path = directory.join("descendant.pid");
        wait_for(&path);
        let pid = std::fs::read_to_string(path)
            .unwrap()
            .parse::<u32>()
            .unwrap();
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!handle.is_null() && handle != INVALID_HANDLE_VALUE);
        // OpenProcess transfers ownership of the observation handle to the test.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        assert_eq!(
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) },
            WAIT_TIMEOUT
        );
        handle
    }

    #[test]
    #[ignore = "Child-process fixture, invoked only with a private directory and mode"]
    fn process_fixture() {
        let mode = std::env::var("MON_WINDOWS_JOB_FIXTURE").expect("missing fixture mode");
        let directory = std::env::var_os("MON_WINDOWS_JOB_DIRECTORY").unwrap();
        let directory = Path::new(&directory);
        match mode.as_str() {
            "descendant" => {
                let pending = directory.join("descendant.pid.tmp");
                std::fs::write(&pending, std::process::id().to_string()).unwrap();
                // Existence signals readiness to the parent. Publish only
                // after write_all and close, rather than exposing an empty PID.
                std::fs::rename(pending, directory.join("descendant.pid")).unwrap();
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            "worker" => {
                // This ordinary child must inherit the job; it does not use MON's launcher.
                let mut child = fixture_command(directory, "descendant").spawn().unwrap();
                let _ = child.wait();
            }
            "owner" => {
                initialize().unwrap();
                let mut command = OwnedCommand::new(&std::env::current_exe().unwrap()).unwrap();
                command.command = fixture_command(directory, "worker");
                let _worker = command.spawn().unwrap();
                wait_for(&directory.join("exit-owner"));
                // Deliberately bypass Drop to exercise OS handle teardown.
                std::process::exit(0);
            }
            _ => panic!("unknown fixture mode"),
        }
    }

    #[test]
    fn owned_job_closes_worker_and_ordinary_descendants_on_drop() {
        let directory = tempfile::tempdir().unwrap();
        let mut command = OwnedCommand::new(&std::env::current_exe().unwrap()).unwrap();
        command.command = fixture_command(directory.path(), "worker");
        let child = command.spawn().unwrap();
        let process = child.child.as_handle().try_clone_to_owned().unwrap();
        let leaf = descendant(directory.path());
        drop(child);
        for handle in [process, leaf] {
            assert_eq!(
                unsafe { WaitForSingleObject(handle.as_raw_handle(), 5000) },
                WAIT_OBJECT_0
            );
        }
        assert!(command.spawn().is_err());
    }

    #[test]
    fn parent_process_exit_without_drop_terminates_descendants() {
        let directory = tempfile::tempdir().unwrap();
        let mut owner =
            ManagedChild::direct(fixture_command(directory.path(), "owner").spawn().unwrap());
        let leaf = descendant(directory.path());
        std::fs::write(directory.path().join("exit-owner"), b"exit").unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(owner.child.as_raw_handle(), 5000) },
            WAIT_OBJECT_0
        );
        assert!(owner.child.wait().unwrap().success());
        assert_eq!(
            unsafe { WaitForSingleObject(leaf.as_raw_handle(), 5000) },
            WAIT_OBJECT_0
        );
    }
}
