//! Model smoke-test evidence and physical revalidation.
use crate::engine::diarization::DiarizationBackend;
use crate::placement::files::require_closed_to_writers;
use crate::placement::{canonical_id, PlacementRecord};
use mon_contracts::{Engine, PackageManifest};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Preparing,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}
impl CheckState {
    pub fn text(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CheckSummary {
    pub operation_id: String,
    pub package_id: String,
    pub review_hash: String,
    pub adapter_revision: u32,
    pub state: CheckState,
    pub error_message: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Artifact {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProbeReport {
    pub schema_version: u32,
    pub operation_id: String,
    pub package_id: String,
    pub review_hash: String,
    pub engine: Engine,
    pub declared_engine_version: String,
    pub adapter_revision: u32,
    pub settings: serde_json::Value,
    pub artifacts: Vec<Artifact>,
    pub elapsed_ms: u64,
}
fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// CPU threads of the installation check, the same as the default of meeting jobs.
pub const CHECK_THREADS: u32 = 4;
/// Checks saved before they used `CHECK_THREADS` recorded one thread. They stay
/// valid, so installed models are not checked again.
const EARLIER_CHECK_THREADS: u32 = 1;

pub fn settings(engine: Engine) -> serde_json::Value {
    use serde_json::json;
    match engine {
        Engine::Asr => {
            json!({"protocol":"asr-result-v1","threads":CHECK_THREADS,"provider":"cpu","input":"synthetic-silence-16k-mono-pcm16-10s"})
        }
        Engine::Whisper => {
            json!({"protocol":"whisper-cli-json-v1","threads":CHECK_THREADS,"useGpu":false,"language":"ja","translate":false,"beamSize":5,"input":"synthetic-silence-16k-mono-pcm16-10s","prompt":""})
        }
        Engine::Sherpa => {
            json!({"protocol":"sherpa-offline-diarization-v1","threads":CHECK_THREADS,"provider":"cpu","numSpeakers":null,"clusterThresholdMilli":500,"windowShiftMilli":500,"minDurationOnMs":300,"minDurationOffMs":500,"input":"synthetic-silence-16k-mono-pcm16-10s"})
        }
        Engine::Llama => {
            json!({"protocol":"llama-completion-json-v1","threads":CHECK_THREADS,"contextTokens":2048,"predictionTokens":64,"gpuLayers":0,"seed":42,"input":"synthetic-json-ok-true-v1"})
        }
    }
}
/// The fixed conditions of the installation check for this package.
pub fn package_settings(manifest: &PackageManifest) -> serde_json::Value {
    let backend = manifest.backend.as_ref().map(|b| b.id.as_str());
    if manifest.engine == Engine::Sherpa {
        // An unknown backend does not pass the check of the manifest.
        match DiarizationBackend::from_saved(backend) {
            Ok(DiarizationBackend::NemoSpeech) => {
                return serde_json::json!({"protocol":"nemo-speech-rttm-v1","provider":"cpu","preset":"v3-offline","input":"synthetic-silence-16k-mono-pcm16-10s"});
            }
            Ok(DiarizationBackend::SherpaOnnx) | Err(_) => {}
        }
    }
    settings(manifest.engine)
}
/// Whether conditions saved with a successful check still prove this package.
fn proves_package(manifest: &PackageManifest, saved: &serde_json::Value) -> bool {
    let mut conditions = package_settings(manifest);
    if *saved == conditions {
        return true;
    }
    match conditions.get_mut("threads") {
        Some(threads) => {
            *threads = EARLIER_CHECK_THREADS.into();
            *saved == conditions
        }
        None => false,
    }
}
pub fn artifact_names(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Asr => &["input.wav", "result.json", "stderr.log", "stdout.log"],
        Engine::Whisper => &["input.wav", "result.json", "stderr.log", "stdout.log"],
        Engine::Sherpa => &["input.wav", "stderr.log", "stdout.log"],
        Engine::Llama => &[
            "prompt.txt",
            "result.json",
            "schema.json",
            "stderr.log",
            "system.txt",
        ],
    }
}

impl ProbeReport {
    pub fn validate(&self, record: &PlacementRecord) -> Result<(), String> {
        record.validate()?;
        self.validate_portable(record)
    }
    pub fn validate_portable(&self, record: &PlacementRecord) -> Result<(), String> {
        record.validate_portable()?;
        let names = artifact_names(record.manifest.engine);
        if self.schema_version != 1
            || self.adapter_revision != 1
            || !canonical_id(&self.operation_id)
            || self.package_id != record.package_id
            || self.review_hash != record.review_hash
            || self.engine != record.manifest.engine
            || self.declared_engine_version != record.manifest.engine_version
            || !proves_package(&record.manifest, &self.settings)
            || self.artifacts.len() != names.len()
            || self.elapsed_ms > i64::MAX as u64
        {
            return Err("モデル互換性の試行条件・対象が一致しません".into());
        }
        for (artifact, name) in self.artifacts.iter().zip(names.iter().copied()) {
            if artifact.name != name || artifact.size > 16 * 1024 * 1024 || !hash(&artifact.sha256)
            {
                return Err("モデル互換性の入力・出力・ログ証拠が不正です".into());
            }
        }
        Ok(())
    }
    pub fn encoded(&self, record: &PlacementRecord) -> Result<(String, String), String> {
        self.validate(record)?;
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if json.len() > 65536 {
            return Err("互換性の記録が上限を超えています".into());
        }
        let hash = mon_core::hash::sha256_hex(json.as_bytes());
        Ok((json, hash))
    }
}

// Fixed jobs recheck their own package, not today's profile/check selection.
// No trial is run and no database/model record is changed.
pub fn verify_fixed_package(
    models_root: &Path,
    record: &PlacementRecord,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    record.validate()?;

    verify_package(models_root, record, cancelled).map(|_| ())
}

pub fn check_cancelled(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("モデル互換性確認を取り消しました".into())
    } else {
        Ok(())
    }
}
fn package_path(models_root: &Path, package: &str) -> Result<PathBuf, String> {
    if !models_root.is_absolute() || !canonical_id(package) {
        return Err("モデル管理領域・IDが不正です".into());
    }
    let root_meta = models_root.symlink_metadata().map_err(|e| e.to_string())?;
    if !root_meta.is_dir() {
        return Err("モデル管理領域が通常フォルダーではありません".into());
    }
    let root = models_root.canonicalize().map_err(|e| e.to_string())?;
    let path = root.join(package);
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != path {
        return Err("モデル配置先の実体・権限が不正です".into());
    }
    require_closed_to_writers(&root)?;
    require_closed_tree(&path)?;
    Ok(path)
}
/// The package folder and everything in it. Links are rejected by the metadata read.
fn require_closed_tree(root: &Path) -> Result<(), String> {
    let mut pending = vec![root.to_path_buf()];
    let mut count = 0_usize;
    while let Some(path) = pending.pop() {
        count += 1;
        if count > 16384 {
            return Err("モデルパッケージの構成上限です".into());
        }
        require_closed_to_writers(&path)?;
        if path.symlink_metadata().map_err(|e| e.to_string())?.is_dir() {
            for entry in std::fs::read_dir(&path).map_err(|e| e.to_string())? {
                pending.push(entry.map_err(|e| e.to_string())?.path());
            }
        }
    }
    Ok(())
}
pub fn verify_package(
    models_root: &Path,
    record: &PlacementRecord,
    cancelled: &impl Fn() -> bool,
) -> Result<PathBuf, String> {
    check_cancelled(cancelled)?;
    let path = package_path(models_root, &record.package_id)?;
    mon_native::file_verification::verification::inventory(&path)?;
    let report = crate::package::inspect(&path, cancelled)?;
    if report.review_hash != record.review_hash {
        return Err("配置済みモデルの全構成・容量・SHAが変わっています".into());
    }
    Ok(path)
}
fn artifact(
    directory: &Path,
    name: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<Artifact, String> {
    let path = directory.join(name);
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.len() > 16 * 1024 * 1024
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("互換性の証拠が通常ファイルではないか上限を超えています".into());
    }
    let mut file = File::open(&path).map_err(|e| e.to_string())?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut count = 0_u64;
    let mut buffer = [0_u8; 65536];
    loop {
        check_cancelled(cancelled)?;
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        count = count
            .checked_add(n as u64)
            .ok_or("互換性の証拠容量が範囲外です")?;
        if count > 16 * 1024 * 1024 {
            return Err("互換性の証拠が増大しました".into());
        }
        hash.update(&buffer[..n]);
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let same = |current: &std::fs::Metadata| {
        #[cfg(unix)]
        if current.dev() != before.dev() || current.ino() != before.ino() {
            return false;
        }
        #[cfg(windows)]
        if !mon_native::windows_files::ordinary(current) {
            return false;
        }
        current.is_file()
            && current.len() == before.len()
            && current.modified().ok() == before.modified().ok()
    };
    if count != before.len()
        || !same(&meta)
        || !same(&file.metadata().map_err(|e| e.to_string())?)
        || !same(&path.symlink_metadata().map_err(|e| e.to_string())?)
    {
        return Err("照合中に互換性の証拠が変更されました".into());
    }
    Ok(Artifact {
        name: name.into(),
        size: count,
        sha256: mon_core::hash::sha256_output_hex(hash.finalize()),
    })
}
pub fn artifacts(
    directory: &Path,
    record: &PlacementRecord,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<Artifact>, String> {
    artifact_names(record.manifest.engine)
        .iter()
        .map(|name| artifact(directory, name, cancelled))
        .collect()
}
pub fn verify_saved_artifacts(
    models_root: &Path,
    record: &PlacementRecord,
    report: &ProbeReport,
    cancelled: &impl Fn() -> bool,
) -> Result<PathBuf, String> {
    report.validate(record)?;
    let package_path = verify_package(models_root, record, cancelled)?;
    let check_root = models_root
        .parent()
        .ok_or("モデル管理領域の親がありません")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join("model-checks");
    if !check_root
        .symlink_metadata()
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("互換性の記録領域が通常フォルダーではありません".into());
    }
    let directory = check_root.join(&report.operation_id);
    if directory.canonicalize().map_err(|e| e.to_string())? != directory
        || artifacts(&directory, record, cancelled)? != report.artifacts
    {
        return Err("保存済みの互換性試行の証拠が欠損・変更されています".into());
    }
    check_cancelled(cancelled)?;
    Ok(package_path)
}

#[cfg(test)]
mod tests {
    use super::package_path;
    use crate::placement::files::fs::Directory;
    use mon_native::test_support::{private_tempdir, share_with_others, share_writing_with_others};

    /// A placed package: application data, the managed root, the package and one weight file.
    fn placed() -> (tempfile::TempDir, std::path::PathBuf, String) {
        let app_data = private_tempdir();
        let models = app_data.path().canonicalize().unwrap().join("models");
        let id = uuid::Uuid::new_v4().to_string();
        let package = Directory::root(&models).unwrap().child(&id, true).unwrap();
        let (file, _) = package.create("weights/model.bin").unwrap();
        drop(file);
        (app_data, models, id)
    }

    fn entries(models: &std::path::Path, id: &str) -> [std::path::PathBuf; 4] {
        let package = models.join(id);
        let weights = package.join("weights");
        let file = weights.join("model.bin");
        [models.to_path_buf(), package, weights, file]
    }

    #[test]
    fn models_readable_by_other_users_stay_usable() {
        let (_app_data, models, id) = placed();
        for path in entries(&models, &id) {
            share_with_others(&path);
        }
        package_path(&models, &id).unwrap();
    }

    #[test]
    fn model_folders_and_files_writable_by_other_users_are_rejected() {
        for index in 0..4 {
            let (_app_data, models, id) = placed();
            package_path(&models, &id).unwrap();
            let path = &entries(&models, &id)[index];
            share_writing_with_others(path);
            let error = package_path(&models, &id).unwrap_err();
            assert!(
                error.contains("実体・権限が不正"),
                "{}: {error}",
                path.display()
            );
        }
    }

    // A tool or policy can grant access higher up after the model was placed.
    #[cfg(windows)]
    #[test]
    fn only_an_inherited_write_grant_makes_a_placed_model_unusable() {
        use mon_native::test_support::grant_everyone;
        let (app_data, models, id) = placed();
        grant_everyone(app_data.path(), "(OI)(CI)(RX)");
        let inherited = mon_native::fs::symlink_metadata(models.join(&id)).unwrap();
        assert_ne!(inherited.mode() & 0o077, 0);
        package_path(&models, &id).unwrap();
        // Placement, download and removal open the managed folders through this type.
        Directory::root(&models).unwrap().child(&id, false).unwrap();

        grant_everyone(app_data.path(), "(OI)(CI)(M)");
        assert!(package_path(&models, &id).is_err());
        assert!(Directory::root(&models).is_err());
    }

    // Changing the owner needs elevation, so this runs where the tests are elevated (CI).
    #[cfg(windows)]
    #[test]
    fn model_folder_owned_by_another_account_is_rejected() {
        let (_app_data, models, id) = placed();
        let package = models.join(&id);
        let shown = package.to_string_lossy();
        let output = std::process::Command::new("icacls.exe")
            .arg(shown.strip_prefix(r"\\?\").unwrap_or(&shown))
            .args(["/setowner", "*S-1-5-32-545"])
            .output()
            .unwrap();
        if !output.status.success() {
            eprintln!("Skipped: changing the owner of a folder needs elevation");
            return;
        }
        assert!(package_path(&models, &id).is_err());
    }
}
