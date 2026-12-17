use crate::capture_scope::CaptureScope;
use mon_media::input_levels::LevelFeed;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

fn recording_command(
    binary: &Path,
    output: &Path,
    parent_pid: u32,
    microphone_uid: Option<&str>,
    scope: &CaptureScope,
    session_id: &str,
) -> Result<Command, String> {
    scope.validate()?;
    if !mon_media::input_levels::valid_owner(session_id) {
        return Err("入力確認の録音IDが不正です".into());
    }
    let mut command = Command::new(binary);
    mon_native::process::configure(&mut command, mon_native::process::Purpose::Capture);
    command
        .arg("--capture-format")
        .arg("wav-v1")
        .arg("--output")
        .arg(output)
        .arg("--mode")
        .arg(&scope.mode)
        .arg("--backend")
        .arg(capture_backend())
        .arg("--scenario")
        .arg(format!("mon-app-{}", scope.mode))
        .arg("--stop-on-file")
        .arg("--parent-pid")
        .arg(parent_pid.to_string())
        .arg("--until-stopped")
        // The helper publishes live levels as JSON lines on stdout; spawn()
        // owns the reader. Nothing else may use this stream.
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(uid) = microphone_uid {
        command.arg("--microphone-uid").arg(uid);
    }
    command.arg("--input-level-owner").arg(session_id);
    if let Some(identity) = &scope.application {
        command
            .arg("--pid")
            .arg(identity.pid.to_string())
            .arg("--application-identity")
            .arg(serde_json::to_string(identity).map_err(|e| e.to_string())?);
    }
    Ok(command)
}

pub struct SpawnedCapture {
    pub child: Child,
    /// The newest live levels the helper published on its standard output.
    pub levels: Arc<LevelFeed>,
    #[cfg(windows)]
    pub job: mon_native::windows_job::Job,
}

pub fn spawn(
    binary: &Path,
    output: &Path,
    microphone_uid: Option<&str>,
    scope: &CaptureScope,
    session_id: &str,
    report_diagnostic: impl Fn(&str) + Send + Sync + 'static,
) -> Result<SpawnedCapture, String> {
    let mut command = recording_command(
        binary,
        output,
        std::process::id(),
        microphone_uid,
        scope,
        session_id,
    )?;
    command.arg("--generation-lease");
    let levels = LevelFeed::new(session_id)?;
    let report_diagnostic = Arc::new(report_diagnostic);
    #[cfg(windows)]
    let job = {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        mon_native::windows_job::initialize().map_err(|e| e.to_string())?;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        mon_native::windows_job::Job::new().map_err(|e| e.to_string())?
    };
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    if let Some(stdout) = child.stdout.take() {
        let feed = levels.clone();
        let report = report_diagnostic.clone();
        let reader = std::thread::Builder::new()
            .name("mon-capture-levels".into())
            .spawn(move || {
                feed.pump(stdout);
                let counts = feed.counts();
                if counts.rejected != 0 {
                    report(&format!(
                        "mon_capture_levels: rejected={} ignored={}",
                        counts.rejected, counts.ignored
                    ));
                }
            });
        if let Err(error) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.to_string());
        }
    }
    if let Some(stderr) = child.stderr.take() {
        let report_diagnostic = report_diagnostic.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut input = std::io::BufReader::new(stderr);
            let mut line = Vec::new();
            loop {
                line.clear();
                match std::io::Read::by_ref(&mut input)
                    .take(mon_native::process::Purpose::Capture.policy().stderr_bytes + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) | Err(_) => break,
                    _ => {}
                }
                if line.len() as u64 > mon_native::process::Purpose::Capture.policy().stderr_bytes {
                    continue;
                }
                if let Ok(value) = std::str::from_utf8(&line) {
                    if value.starts_with("mon_capture_") {
                        report_diagnostic(value.trim());
                    }
                }
            }
        });
    }

    #[cfg(windows)]
    if let Err(error) = job.assign_and_resume(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error.to_string());
    }
    Ok(SpawnedCapture {
        child,
        levels,
        #[cfg(windows)]
        job,
    })
}

/// Keep a failed status check from releasing an unreaped child to publication.
pub fn poll_exit(
    child: &Mutex<Child>,
    report_error: impl FnOnce(&str),
) -> Result<Option<bool>, String> {
    let status = child
        .lock()
        .map_err(|_| "録音プロセスのロックに失敗しました".to_string())
        .and_then(|mut process| process.try_wait().map_err(|error| error.to_string()));
    match status {
        Ok(status) => Ok(status.map(|status| status.success())),
        Err(error) => {
            report_error(&error);
            if let Ok(mut process) = child.lock() {
                let _ = process.kill();
                if process.wait().is_ok() {
                    return Ok(Some(false));
                }
            }
            Err(error)
        }
    }
}

pub fn capture_backend() -> &'static str {
    if cfg!(target_os = "windows") {
        "wasapi"
    } else {
        "coreaudio"
    }
}

pub fn manifest_state(output: &Path) -> Option<String> {
    let manifest = manifest_bytes(output)?;
    let value: serde_json::Value = serde_json::from_slice(&manifest).ok()?;
    value.get("state")?.as_str().map(str::to_owned)
}

pub fn manifest_error(output: &Path) -> Option<String> {
    let bytes = manifest_bytes(output)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let details = value
        .get("errors")?
        .as_array()?
        .iter()
        .filter_map(|error| error.as_str())
        .take(3)
        .collect::<Vec<_>>()
        .join("; ");
    if details.is_empty() {
        None
    } else {
        Some(details.chars().take(400).collect())
    }
}

fn manifest_bytes(output: &Path) -> Option<Vec<u8>> {
    let file = File::open(output.join("manifest.json")).ok()?;
    if file.metadata().ok()?.len() > mon_media::capture_manifest::MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(mon_media::capture_manifest::MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    mon_media::capture_manifest::validate_size(&bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "735027d4-a03e-43d3-830a-21e767dfaf88";

    #[test]
    #[cfg(any(unix, windows))]
    fn segmented_manifest_monitor_preserves_large_state_and_bounded_error() {
        let root = tempfile::tempdir().unwrap();
        let status = |lane| {
            serde_json::json!({"schemaVersion":2,"ownerId":SESSION,"lane":lane,
            "sealedSegments":0,"sealedFrames":0,"lastEntrySHA256":null,"producerClosed":false,"failure":null})
        };
        let mut value = serde_json::json!({"schemaVersion":4,"inputDiagnosticsState":"unavailable","recordingOwnerId":SESSION,"state":"failed",
            "errors":["storage failed"],"microphone":{"rawSegments":status("microphone")},
            "system":{"rawSegments":status("system")},"padding":"x".repeat(256*1024)});
        std::fs::write(root.path().join("manifest.json"), value.to_string()).unwrap();
        assert_eq!(manifest_state(root.path()).as_deref(), Some("failed"));
        assert_eq!(
            manifest_error(root.path()).as_deref(),
            Some("storage failed")
        );
        value.as_object_mut().unwrap().remove("recordingOwnerId");
        std::fs::write(root.path().join("manifest.json"), value.to_string()).unwrap();
        assert!(manifest_state(root.path()).is_none());
        assert!(manifest_error(root.path()).is_none());
    }

    #[test]
    fn invalid_level_owner_never_becomes_a_capture_command() {
        let scope = crate::capture_scope::CaptureScope {
            mode: "system".into(),
            application: None,
        };
        for id in [
            "../outside",
            "735027d4-a03e-13d3-830a-21e767dfaf88",
            "735027d4-a03e-43d3-030a-21e767dfaf88",
        ] {
            assert!(recording_command(
                Path::new("/tmp/probe"),
                Path::new("/tmp/output"),
                1234,
                Some("usb"),
                &scope,
                id
            )
            .is_err());
        }
    }

    #[test]
    fn product_recording_waits_for_stop_or_parent_exit_without_a_duration_deadline() {
        let binary = Path::new("/tmp/mon-command-test/probe");
        let output = Path::new("/tmp/mon-command-test/audio with spaces");
        let scope = crate::capture_scope::CaptureScope {
            mode: "system".into(),
            application: None,
        };
        let command = recording_command(
            binary,
            output,
            1234,
            Some("USB input/名前 with spaces"),
            &scope,
            SESSION,
        )
        .unwrap();
        assert_eq!(command.get_program(), binary.as_os_str());
        let arguments: Vec<_> = command.get_args().collect();
        let expected = [
            "--capture-format",
            "wav-v1",
            "--output",
            output.to_str().unwrap(),
            "--mode",
            "system",
            "--backend",
            if cfg!(windows) { "wasapi" } else { "coreaudio" },
            "--scenario",
            "mon-app-system",
            "--stop-on-file",
            "--parent-pid",
            "1234",
            "--until-stopped",
            "--microphone-uid",
            "USB input/名前 with spaces",
            "--input-level-owner",
            SESSION,
        ];
        assert_eq!(
            arguments,
            expected
                .iter()
                .map(std::ffi::OsStr::new)
                .collect::<Vec<_>>()
        );
        assert!(!arguments.contains(&std::ffi::OsStr::new("--duration")));
    }

    #[test]
    fn automatic_microphone_command_omits_fixed_uid_but_keeps_owner() {
        let scope = crate::capture_scope::CaptureScope {
            mode: "system".into(),
            application: None,
        };
        let command = recording_command(
            Path::new("/tmp/probe"),
            Path::new("/tmp/output"),
            1234,
            None,
            &scope,
            SESSION,
        )
        .unwrap();
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert!(!args.contains(&"--microphone-uid"));
        assert_eq!(
            args[args
                .iter()
                .position(|arg| *arg == "--input-level-owner")
                .unwrap()
                + 1],
            SESSION
        );
    }

    #[test]
    fn application_command_binds_the_process_instance_as_one_json_argument() {
        let identity = crate::capture_scope::ApplicationIdentity {
            pid: 456,
            bundle_identifier: "com.example.名前 with spaces".into(),
            launch_time_us: 1791100000000001,
        };
        let scope = crate::capture_scope::CaptureScope {
            mode: "application".into(),
            application: Some(identity.clone()),
        };
        let command = recording_command(
            Path::new("/tmp/probe"),
            Path::new("/tmp/output"),
            1234,
            Some("usb"),
            &scope,
            SESSION,
        )
        .unwrap();
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        let value = |flag: &str| args[args.iter().position(|a| *a == flag).unwrap() + 1];
        assert_eq!(value("--mode"), "application");
        assert_eq!(value("--scenario"), "mon-app-application");
        assert_eq!(value("--pid"), "456");
        assert_eq!(
            serde_json::from_str::<crate::capture_scope::ApplicationIdentity>(value(
                "--application-identity"
            ))
            .unwrap(),
            identity
        );
        assert_eq!(
            args.iter()
                .filter(|a| **a == "--application-identity")
                .count(),
            1
        );
        assert!(!args.contains(&"--duration"));
        assert!(args.contains(&"--until-stopped"));
        let malformed = crate::capture_scope::CaptureScope {
            mode: "system".into(),
            application: scope.application,
        };
        assert!(recording_command(
            Path::new("/tmp/probe"),
            Path::new("/tmp/output"),
            1234,
            Some("usb"),
            &malformed,
            SESSION
        )
        .is_err());
    }
}
