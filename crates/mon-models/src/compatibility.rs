//! Model smoke-test evidence and physical revalidation.
use crate::placement::{canonical_id, PlacementRecord};
use mon_contracts::Engine;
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
pub fn settings(engine: Engine) -> serde_json::Value {
    use serde_json::json;
    match engine {
        Engine::Asr => {
            json!({"protocol":"asr-result-v1","threads":1,"provider":"cpu","input":"synthetic-silence-16k-mono-pcm16-10s"})
        }
        Engine::Whisper => {
            json!({"protocol":"whisper-cli-json-v1","threads":1,"useGpu":false,"language":"ja","translate":false,"beamSize":5,"input":"synthetic-silence-16k-mono-pcm16-10s","prompt":""})
        }
        Engine::Sherpa => {
            json!({"protocol":"sherpa-offline-diarization-v1","threads":1,"provider":"cpu","numSpeakers":null,"clusterThresholdMilli":500,"windowShiftMilli":500,"minDurationOnMs":300,"minDurationOffMs":500,"input":"synthetic-silence-16k-mono-pcm16-10s"})
        }
        Engine::Llama => {
            json!({"protocol":"llama-completion-json-v1","threads":1,"contextTokens":2048,"predictionTokens":64,"gpuLayers":0,"seed":42,"input":"synthetic-json-ok-true-v1"})
        }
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
            || self.settings != settings(record.manifest.engine)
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
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    let private = meta.permissions().mode() & 0o077 == 0;
    #[cfg(windows)]
    let private = mon_native::windows_files::ordinary(&meta);
    if !meta.is_dir() || !private || path.canonicalize().map_err(|e| e.to_string())? != path {
        return Err("モデル配置先の実体・権限が不正です".into());
    }
    Ok(path)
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
        if current.dev() != before.dev()
            || current.ino() != before.ino()
            || current.ctime() != before.ctime()
            || current.ctime_nsec() != before.ctime_nsec()
        {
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
