use super::*;
use mon_test_worker::Step;

/// A resident runtime made of the fake worker with the steps, placed where the product
/// resolves its snapshot (`inference-runtimes/<sha256>/<name>`).
pub fn fixture(steps: &[Step]) -> (tempfile::TempDir, PathBuf, Snapshot) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let bytes = mon_test_worker::executable_bytes();
    let snapshot = Snapshot {
        gpu: None,
        continuous_vad: false,
        whisper_whole_input: None,
        windows_continuous_vad_libraries: None,
        libraries: Default::default(),
        protocol: 1,
        engine: "asr-transducer".into(),
        name: format!("mon-transducer-worker{}", std::env::consts::EXE_SUFFIX),
        bytes: bytes.len() as u64,
        sha256: mon_core::hash::sha256_hex(&bytes),
    };
    let directory = root.join("inference-runtimes").join(&snapshot.sha256);
    std::fs::create_dir_all(&directory).unwrap();
    mon_test_worker::install_at(&directory.join(&snapshot.name), steps);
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
