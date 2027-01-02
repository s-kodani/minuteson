//! Shared identity and lifetime guards for local native inference engines.
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
pub mod resident;
pub use mon_native::file_verification::Fingerprint;
pub use mon_native::file_verification::{verification, StableFile};
#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "macos")]
mod guard_core;
#[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
mod guard_test_executable;
#[cfg(all(test, target_os = "macos"))]
mod guard_tests;

pub struct ManagedChild {
    pub child: Child,
    #[cfg(target_os = "windows")]
    job: Option<windows::Job>,
    #[cfg(target_os = "macos")]
    owner: Option<std::os::unix::net::UnixStream>,
}

pub fn native_environment(command: &mut Command) {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            command
                .env("SystemRoot", &root)
                .env("PATH", PathBuf::from(root).join("System32"));
        }
    }
    #[cfg(not(windows))]
    let _ = command;
}
impl ManagedChild {
    // Import helpers already have their own parent-PID protocol. This preserves
    // that existing path; native inference uses OwnedCommand instead.
    pub fn direct(child: Child) -> Self {
        Self {
            child,
            #[cfg(target_os = "windows")]
            job: None,
            #[cfg(target_os = "macos")]
            owner: None,
        }
    }
}

/// Native inference uses an OS-owned lifetime: a macOS guardian or Windows jobs.
/// No PID from a receipt, file or later scan is adopted.
pub struct OwnedCommand {
    pub command: Command,
    // 組み立てた時点の引数の数。macOS の見張り役の引数で、ほかの OS では 0。
    launcher_args: usize,
    #[cfg(target_os = "windows")]
    job: Option<windows::Job>,
    #[cfg(target_os = "macos")]
    receiver: Option<std::os::unix::net::UnixStream>,
    #[cfg(target_os = "macos")]
    owner: Option<std::os::unix::net::UnixStream>,
}
/// What stands in for the program of a package that has none.
const RESIDENT_WORKER: &str = "mon-resident-worker";

impl OwnedCommand {
    pub fn new(program: &Path) -> Result<Self, String> {
        Self::for_purpose(program, mon_native::process::Purpose::Inference)
    }
    /// A request to the resident worker, which receives only the arguments.
    /// `program` is what an older package or a test double names; the product
    /// never starts it.
    pub fn for_resident(
        program: Option<&Fingerprint>,
        purpose: mon_native::process::Purpose,
    ) -> Result<Self, String> {
        Self::for_purpose(
            program.map_or(Path::new(RESIDENT_WORKER), |file| file.path.as_path()),
            purpose,
        )
    }
    pub fn for_purpose(
        program: &Path,
        purpose: mon_native::process::Purpose,
    ) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            windows::initialize().map_err(|e| e.to_string())?;
            let job = windows::Job::new().map_err(|e| e.to_string())?;
            let mut command = Command::new(program);
            mon_native::process::configure(&mut command, purpose);
            command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
            Ok(Self {
                launcher_args: command.get_args().count(),
                command,
                job: Some(job),
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let mut command = Command::new(program);
            mon_native::process::configure(&mut command, purpose);
            Ok(Self {
                launcher_args: command.get_args().count(),
                command,
            })
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::{fd::AsRawFd, unix::process::CommandExt};
            let executable = guard_executable()?;
            let (receiver, owner) =
                std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
            for stream in [&receiver, &owner] {
                if unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
            }
            let fd = receiver.as_raw_fd();
            let mut command = Command::new(executable);
            mon_native::process::configure(&mut command, purpose);
            command.args([
                std::ffi::OsString::from(guard_core::ENTRY),
                std::process::id().to_string().into(),
                guard_core::OWNER_FD.to_string().into(),
                program.as_os_str().to_owned(),
                "--".into(),
            ]);
            // Only async-signal-safe descriptor operations happen after fork;
            // all allocation and parsing runs after exec in the guardian.
            unsafe {
                command.pre_exec(move || {
                    if libc::dup2(fd, guard_core::OWNER_FD) < 0
                        || libc::fcntl(guard_core::OWNER_FD, libc::F_SETFD, 0) < 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            Ok(Self {
                launcher_args: command.get_args().count(),
                command,
                receiver: Some(receiver),
                owner: Some(owner),
            })
        }
    }
    /// 呼び出し側が足した、エンジンへの引数だけを返す。起動用の引数は含めない。
    fn engine_args(&self) -> impl Iterator<Item = &std::ffi::OsStr> {
        self.command.get_args().skip(self.launcher_args)
    }
    pub fn spawn(&mut self) -> Result<ManagedChild, std::io::Error> {
        #[cfg(target_os = "macos")]
        if self.owner.is_none() || self.receiver.is_none() {
            return Err(std::io::Error::other(
                "engine ownership channel was already consumed",
            ));
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            // Callers configure the command after construction; enforce this
            // invariant at the actual spawn boundary as well.
            self.command
                .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
            let job = self
                .job
                .take()
                .ok_or_else(|| std::io::Error::other("worker job was already consumed"))?;
            let mut child = self.command.spawn()?;
            if let Err(error) = job.assign_and_resume(&child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok(ManagedChild {
                child,
                job: Some(job),
            })
        }
        #[cfg(not(target_os = "windows"))]
        let child = self.command.spawn()?;
        #[cfg(target_os = "macos")]
        {
            self.receiver.take();
            Ok(ManagedChild {
                child,
                owner: self.owner.take(),
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        Ok(ManagedChild::direct(child))
    }
}

#[cfg(all(not(any(test, feature = "test-support")), target_os = "macos"))]
fn guard_executable() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}
#[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
fn guard_executable() -> Result<PathBuf, String> {
    guard_test_executable::executable()
}
#[cfg(target_os = "macos")]
pub fn guard_entry() -> Option<i32> {
    guard_core::dispatch(&std::env::args_os().skip(1).collect::<Vec<_>>())
}
impl Drop for ManagedChild {
    fn drop(&mut self) {
        // Dropping std::process::Child alone leaves a native worker alive.
        #[cfg(target_os = "windows")]
        drop(self.job.take());
        #[cfg(target_os = "macos")]
        if self.owner.take().is_some() {
            // Do not SIGKILL the guard before it can stop/reap its engine group.
            // EOF also happens without Drop when the MON parent is SIGKILLed.
            let _ = self.child.wait();
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_arguments_exclude_the_launcher_arguments() {
        let mut launch =
            OwnedCommand::for_resident(None, mon_native::process::Purpose::Inference).unwrap();
        // macOS だけが、起動用の引数を先に入れる。
        assert_eq!(
            launch.command.get_args().count() > 0,
            cfg!(target_os = "macos")
        );
        assert_eq!(launch.engine_args().count(), 0);
        launch.command.args(["--model", "モデル.gguf"]).arg("--");
        assert_eq!(
            launch.engine_args().collect::<Vec<_>>(),
            ["--model", "モデル.gguf", "--"]
        );
    }
}
