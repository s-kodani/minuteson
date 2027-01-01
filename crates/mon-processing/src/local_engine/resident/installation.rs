//! Path-free, immutable worker identity. Runtime bytes stay outside meeting
//! backups and are retained by content hash across app upgrades, as long as a
//! job that can still run needs them.
use super::*;
#[cfg(all(unix, any(test, feature = "test-support")))]
use std::os::unix::fs::PermissionsExt;

#[cfg(any(test, feature = "test-support"))]
use mon_models::engine::resident::ensure_directory;
pub use mon_models::engine::resident::{RequestKind, Snapshot, WorkerEngine};

pub fn resolve(snapshot: &Snapshot, root: &Path) -> Result<Fingerprint, String> {
    snapshot.resolve_from(root, || Ok(resources()?.join(snapshot.bundled_path())))
}

#[cfg(windows)]
pub fn windows_runtime_resources() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed = exe
        .parent()
        .ok_or("アプリの場所がありません")?
        .join("windows-runtime");
    if installed.is_dir() {
        return installed.canonicalize().map_err(|e| e.to_string());
    }
    // Build-tree runs use the same packaged resource directory as the installer.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.cache/windows-runtime/package")
        .canonicalize()
        .map_err(|_| "Windows推論ランタイムをビルドしてください".into())
}

#[cfg(windows)]
fn resources() -> Result<PathBuf, String> {
    Ok(windows_runtime_resources()?.join("workers"))
}

#[cfg(not(windows))]
fn resources() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = executable.parent().ok_or("アプリの実行位置がありません")?;
    if parent.file_name().is_some_and(|v| v == "MacOS") {
        return Ok(parent
            .parent()
            .ok_or("アプリのResourcesがありません")?
            .join("Resources/inference-runtime"));
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.cache/inference-runtime/package")
        .canonicalize()
        .map_err(|_| "常駐推論ランタイムをビルドしてください".to_string())
}
pub fn prepare(root: &Path, engine: WorkerEngine) -> Result<Option<Snapshot>, String> {
    // Unit fixtures use frozen synthetic engines on every OS. Real bundled
    // runtime tests opt into prepare_installed rather than ambient resources.
    #[cfg(any(test, feature = "test-support"))]
    {
        if let Some(snapshot) = super::ADMISSION.with(|v| v.borrow().clone()) {
            snapshot.accepts(engine.request())?;
            resolve(&snapshot, root)?;
            return Ok(Some(snapshot));
        }
        if super::INSTALLED_ADMISSION.with(|cell| cell.get()) {
            return prepare_installed(root, engine);
        }
        synthetic(root, engine).map(Some)
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        prepare_installed(root, engine)
    }
}

pub fn prepare_installed(root: &Path, engine: WorkerEngine) -> Result<Option<Snapshot>, String> {
    #[cfg(windows)]
    {
        let path = resources()?.join("runtime-index.json");
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        if bytes.len() > 65536 {
            return Err("Windows推論定義が上限を超えています".into());
        }
        let entries: Vec<Snapshot> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let snapshot = entries
            .into_iter()
            .find(|s| s.engine == engine.id())
            .ok_or("Windows推論エンジンがありません")?;
        resolve(&snapshot, root)?;
        Ok(Some(snapshot))
    }
    #[cfg(not(windows))]
    {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("この環境の常駐推論ワーカーは未対応です".into());
        }
        prepare_bundled(root, engine, &resources()?).map(Some)
    }
}

// Windows の製品では使わない（Windows 以外の分岐と試験が使う）。
#[cfg_attr(windows, allow(dead_code))]
fn prepare_bundled(root: &Path, engine: WorkerEngine, bundle: &Path) -> Result<Snapshot, String> {
    let mut bytes = Vec::new();
    File::open(bundle.join("runtime-index.json"))
        .map_err(|e| e.to_string())?
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 65536 {
        return Err("推論ランタイムの定義が上限を超えています".into());
    }
    let snapshots: Vec<Snapshot> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    // Validate the complete set of worker engines, independently of model count.
    let mut engines = WorkerEngine::ALL
        .into_iter()
        .filter(|engine| engine.bundled())
        .map(WorkerEngine::id)
        .collect::<std::collections::BTreeSet<_>>();
    if snapshots.len() != engines.len() {
        return Err("推論ランタイムの構成が不正です".into());
    }
    for snapshot in &snapshots {
        snapshot.validate()?;
        if !engines.remove(snapshot.engine.as_str()) {
            return Err("推論ランタイムの構成が不正です".into());
        }
    }
    let snapshot = snapshots
        .into_iter()
        .find(|s| s.engine == engine.id())
        .ok_or("推論ランタイムがありません")?;
    snapshot.resolve_from(root, || Ok(bundle.join(snapshot.bundled_path())))?;
    Ok(snapshot)
}

/// Removes the workers of earlier app versions that no job can still need, and
/// returns how many folders went. The workers of this app always stay.
pub fn remove_unused(
    storage: &crate::storage::Storage,
    stopping: &impl Fn() -> bool,
) -> Result<usize, String> {
    if !storage
        .root()
        .join(mon_native::layout::INFERENCE_RUNTIMES)
        .is_dir()
    {
        return Ok(0);
    }
    remove_unused_from(storage, &resources()?, stopping)
}

/// `remove_unused` with the folder of the workers that the app carries.
pub fn remove_unused_from(
    storage: &crate::storage::Storage,
    bundle: &Path,
    stopping: &impl Fn() -> bool,
) -> Result<usize, String> {
    let bytes = std::fs::read(bundle.join("runtime-index.json")).map_err(|e| e.to_string())?;
    let current: Vec<Snapshot> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let mut required = storage.required_worker_folders()?;
    for snapshot in &current {
        required.extend(snapshot.directory_names()?);
    }
    let cache = storage.root().join(mon_native::layout::INFERENCE_RUNTIMES);
    let mut count = 0;
    let mut failure = None;
    for entry in std::fs::read_dir(cache).map_err(|e| e.to_string())? {
        if stopping() {
            break;
        }
        let entry = entry.map_err(|e| e.to_string())?;
        // A link is not a directory here, so nothing outside is followed.
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir()
            || !entry
                .file_name()
                .to_str()
                .is_some_and(|name| mon_core::hash::is_sha256_hex(name) && !required.contains(name))
        {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => count += 1,
            Err(error) => failure = Some(error.to_string()),
        }
    }
    failure.map_or(Ok(count), Err)
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn use_test_bundle(root: &Path, bundle: &Path) -> Result<Snapshot, String> {
    let snapshot = prepare_bundled(root, WorkerEngine::Llama, bundle)?;
    if snapshot.gpu.is_some() {
        let accelerated = snapshot.accelerated()?;
        accelerated.resolve_from(root, || Ok(bundle.join(accelerated.bundled_path())))?;
    }
    Ok(snapshot)
}

// Reuse the frozen worker on lost admission responses.
pub fn prepare_job(
    storage: &crate::storage::Storage,
    meeting: &str,
    operation: &str,
    engine: WorkerEngine,
) -> Result<Option<Snapshot>, String> {
    if let Some(existing) = storage
        .list_jobs(meeting)?
        .iter()
        .find(|j| j.operation_id == operation)
    {
        let (spec, _) = storage.fixed_job_input(&existing.id)?;
        let parameters = match engine {
            WorkerEngine::AsrTransducer => &spec.parameters,
            WorkerEngine::Sherpa => &spec.parameters["diarization"],
            WorkerEngine::Llama => &spec.parameters["generation"],
            WorkerEngine::Whisper => return Err("未知の常駐推論工程です".into()),
        };
        let value = parameters
            .get("residentRuntime")
            .filter(|v| !v.is_null())
            .ok_or(mon_models::engine::resident::MISSING_RUNTIME)?;
        return serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|e| e.to_string());
    }
    prepare(storage.root(), engine)
}

#[cfg(any(test, feature = "test-support"))]
const SYNTHETIC: &[u8] = b"# MON unit-test engine substitute\n";
#[cfg(any(test, feature = "test-support"))]
pub(super) fn is_synthetic(snapshot: &Snapshot) -> bool {
    snapshot.sha256 == mon_core::hash::sha256_hex(SYNTHETIC)
}
#[cfg(any(test, feature = "test-support"))]
fn synthetic(root: &Path, engine: WorkerEngine) -> Result<Snapshot, String> {
    let snapshot = Snapshot {
        protocol: 1,
        engine: engine.id().into(),
        name: engine.binary_name().into(),
        bytes: SYNTHETIC.len() as u64,
        sha256: mon_core::hash::sha256_hex(SYNTHETIC),
        gpu: None,
        continuous_vad: false,
        whisper_whole_input: None,
        windows_continuous_vad_libraries: None,
        libraries: Default::default(),
    };
    snapshot.validate()?;
    let cache = root.join(mon_native::layout::INFERENCE_RUNTIMES);
    ensure_directory(&cache)?;
    let directory = cache.join(&snapshot.sha256);
    ensure_directory(&directory)?;
    let file = directory.join(&snapshot.name);
    if !file.exists() {
        std::fs::write(&file, SYNTHETIC).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    resolve(&snapshot, root)?;
    Ok(snapshot)
}

#[cfg(test)]
mod bundled_runtime_tests {
    use super::*;

    const BUNDLED: [WorkerEngine; 3] = [
        WorkerEngine::Llama,
        WorkerEngine::Sherpa,
        WorkerEngine::AsrTransducer,
    ];

    #[test]
    fn unit_preparation_uses_owned_synthetic_workers_without_installed_resources() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        assert!(WorkerEngine::from_id("unregistered-unit-test-engine").is_err());
        assert!(!root.join("inference-runtimes").exists());
        for engine in BUNDLED {
            let snapshot = prepare(&root, engine).unwrap().unwrap();
            assert!(is_synthetic(&snapshot));
            assert_eq!(snapshot.engine, engine.id());
            let fingerprint = resolve(&snapshot, &root).unwrap();
            assert!(fingerprint
                .path
                .starts_with(root.join("inference-runtimes")));
            assert_eq!(std::fs::read(fingerprint.path).unwrap(), SYNTHETIC);
        }
        let worker = prepare(&root, WorkerEngine::Llama).unwrap().unwrap();
        std::fs::write(resolve(&worker, &root).unwrap().path, b"changed").unwrap();
        assert!(prepare(&root, WorkerEngine::Llama).is_err());
    }

    #[test]
    fn installed_admission_is_explicit_nested_and_restores_after_unwind() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        assert!(!super::super::INSTALLED_ADMISSION.with(|cell| cell.get()));
        let unwind = std::panic::catch_unwind(|| {
            let _outer = super::super::InstalledAdmission::enter();
            {
                let _inner = super::super::InstalledAdmission::enter();
                assert!(super::super::INSTALLED_ADMISSION.with(|cell| cell.get()));
            }
            assert!(super::super::INSTALLED_ADMISSION.with(|cell| cell.get()));
            // Installed admission always rejects an engine that the app does
            // not carry, regardless of whether real resources are present.
            assert!(prepare(&root, WorkerEngine::Whisper).is_err());
            panic!("exercise installed-admission unwind");
        });
        assert!(unwind.is_err());
        assert!(!super::super::INSTALLED_ADMISSION.with(|cell| cell.get()));
        assert!(is_synthetic(
            &prepare(&root, WorkerEngine::Llama).unwrap().unwrap()
        ));
    }

    #[test]
    fn unit_preparation_retains_explicit_admission_and_verifies_engine_and_bytes() {
        struct RestoreAdmission(Option<Snapshot>);
        impl Drop for RestoreAdmission {
            fn drop(&mut self) {
                super::super::ADMISSION.with(|cell| cell.replace(self.0.take()));
            }
        }
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (bundle, _) = bundle_fixture(&root);
        let expected = prepare_bundled(&root, WorkerEngine::Llama, &bundle).unwrap();
        let _restore = RestoreAdmission(
            super::super::ADMISSION.with(|cell| cell.replace(Some(expected.clone()))),
        );
        // A frozen admission must keep precedence over ambient app resources,
        // including when a real-runtime integration scope is active.
        let _installed = super::super::InstalledAdmission::enter();
        let actual = prepare(&root, WorkerEngine::Llama).unwrap().unwrap();
        assert!(!is_synthetic(&actual));
        assert_eq!(actual.sha256, expected.sha256);
        assert!(prepare(&root, WorkerEngine::Sherpa).is_err());
        std::fs::write(resolve(&actual, &root).unwrap().path, b"changed").unwrap();
        assert!(prepare(&root, WorkerEngine::Llama).is_err());
    }

    fn bundle_fixture(root: &Path) -> (PathBuf, Vec<Snapshot>) {
        let bundle = root.join("bundle");
        std::fs::create_dir(&bundle).unwrap();
        let snapshots = ["llama", "sherpa", "asr-transducer"]
            .into_iter()
            .map(|engine| {
                let name = if engine == "asr-transducer" {
                    "mon-transducer-worker".to_owned()
                } else {
                    format!("mon-{engine}-worker")
                };
                let bytes = format!("#!/bin/sh\n# {engine}\nexit 0\n");
                std::fs::write(bundle.join(&name), bytes.as_bytes()).unwrap();
                Snapshot {
                    protocol: 1,
                    engine: engine.into(),
                    name,
                    bytes: bytes.len() as u64,
                    sha256: mon_core::hash::sha256_hex(bytes.as_bytes()),
                    gpu: None,
                    continuous_vad: false,
                    whisper_whole_input: None,
                    windows_continuous_vad_libraries: None,
                    libraries: Default::default(),
                }
            })
            .collect::<Vec<_>>();
        std::fs::write(
            bundle.join("runtime-index.json"),
            serde_json::to_vec(&snapshots).unwrap(),
        )
        .unwrap();
        (bundle, snapshots)
    }

    #[test]
    fn bundled_runtime_prepares_transducer_worker_through_production_admission() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (bundle, snapshots) = bundle_fixture(&root);
        for expected in snapshots {
            let engine = expected.engine_kind().unwrap();
            let actual = prepare_bundled(&root, engine, &bundle).unwrap();
            assert_eq!(actual, expected);
            resolve(&actual, &root).unwrap().verify(&|| false).unwrap();
        }
    }

    #[test]
    fn bundled_runtime_rejects_missing_duplicate_unknown_or_tampered_workers() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (bundle, snapshots) = bundle_fixture(&root);
        for corruption in ["missing", "duplicate", "unknown", "invalid-hash"] {
            let mut entries = snapshots.clone();
            match corruption {
                "missing" => {
                    entries.pop();
                }
                "duplicate" => entries[2] = entries[0].clone(),
                "unknown" => entries[2].engine = "unregistered-worker".into(),
                "invalid-hash" => entries[0].sha256 = "invalid".into(),
                _ => unreachable!(),
            }
            std::fs::write(
                bundle.join("runtime-index.json"),
                serde_json::to_vec(&entries).unwrap(),
            )
            .unwrap();
            assert!(
                prepare_bundled(&root, WorkerEngine::Llama, &bundle).is_err(),
                "{corruption}"
            );
            assert!(!root.join("inference-runtimes").exists());
        }
        std::fs::write(
            bundle.join("runtime-index.json"),
            serde_json::to_vec(&snapshots).unwrap(),
        )
        .unwrap();
        std::fs::write(bundle.join("mon-llama-worker"), b"tampered").unwrap();
        assert!(prepare_bundled(&root, WorkerEngine::Llama, &bundle).is_err());
    }

    #[test]
    #[ignore = "requires a built inference runtime bundle; no model or user data is used"]
    fn bundled_runtime_prepares_actual_app_workers_through_production_admission() {
        let bundle = std::env::var_os("MON_TEST_INFERENCE_RUNTIME")
            .map(PathBuf::from)
            .unwrap_or_else(|| resources().unwrap())
            .canonicalize()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        for engine in BUNDLED {
            let snapshot = prepare_bundled(&root, engine, &bundle).unwrap();
            assert_eq!(snapshot.engine, engine.id());
            resolve(&snapshot, &root)
                .unwrap()
                .verify(&|| false)
                .unwrap();
        }
    }
}

#[cfg(test)]
mod installation_tests {
    use super::*;

    #[test]
    fn first_installation_can_finish_shared_verification_after_staging_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().canonicalize().unwrap();
        let source = directory.join("bundled-worker");
        let bytes = b"#!/bin/sh\nexit 0\n";
        std::fs::write(&source, bytes).unwrap();
        let snapshot = Snapshot {
            protocol: 1,
            engine: "sherpa".into(),
            name: format!("mon-sherpa-worker{}", std::env::consts::EXE_SUFFIX),
            bytes: bytes.len() as u64,
            sha256: mon_core::hash::sha256_hex(bytes),
            gpu: None,
            continuous_vad: false,
            whisper_whole_input: None,
            windows_continuous_vad_libraries: None,
            libraries: Default::default(),
        };
        let scope = crate::local_engine::verification::Scope::enter(true).unwrap();
        let proof = snapshot
            .resolve_from(&directory, || Ok(source.clone()))
            .unwrap();
        assert_eq!(std::fs::read(&proof.path).unwrap(), bytes);
        assert!(!std::fs::read_dir(proof.path.parent().unwrap())
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".install-")));
        scope.finish(&|| false).unwrap();
        assert_eq!(
            snapshot
                .resolve_from(&directory, || panic!("cached worker must be reused"))
                .unwrap(),
            proof
        );
        scope.finish(&|| false).unwrap();
        // Retained verification still protects the published executable.
        std::fs::write(&proof.path, b"tampered").unwrap();
        assert!(scope.finish(&|| false).is_err());
    }
}
