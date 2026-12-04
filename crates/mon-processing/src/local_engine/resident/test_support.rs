use super::*;
use std::os::unix::fs::PermissionsExt;

pub fn fixture(script: &str) -> (tempfile::TempDir, PathBuf, Snapshot) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let worker = root.join("fake-worker");
    std::fs::write(&worker, format!("#!/usr/bin/python3\n{script}")).unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    let proof = Fingerprint::capture(&worker, &|| false).unwrap();
    let snapshot = Snapshot {
        gpu: None,
        continuous_vad: false,
        whisper_whole_input: None,
        windows_continuous_vad_libraries: None,
        protocol: 1,
        engine: "whisper".into(),
        name: "mon-whisper-worker".into(),
        bytes: proof.size,
        sha256: proof.sha256,
    };
    let directory = root.join("inference-runtimes").join(&snapshot.sha256);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::copy(worker, directory.join(&snapshot.name)).unwrap();
    (tmp, root, snapshot)
}

pub struct Admission;
impl Admission {
    pub fn enter(snapshot: Snapshot) -> Self {
        ADMISSION.with(|v| {
            assert!(v.borrow().is_none());
            v.replace(Some(snapshot));
        });
        Self
    }
}
impl Drop for Admission {
    fn drop(&mut self) {
        ADMISSION.with(|v| {
            v.borrow_mut().take();
        });
    }
}
