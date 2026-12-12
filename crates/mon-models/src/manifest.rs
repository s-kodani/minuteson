//! Validation shared by offline download recipes and package inspection.
use crate::engine::diarization;
use mon_contracts::{Engine, PackageManifest, Role, Target};
use std::collections::BTreeSet;

pub const MANIFEST: &str = "mon-model.json";
/// Notice files per package. A statically linked engine ships one license per
/// bundled component, on top of the model's own terms.
const MAX_NOTICES: usize = 32;
pub const WHISPER: &str = "whisper.cpp";
pub const TRANSDUCER: &str = "sherpa-onnx-transducer";
pub const SENSE_VOICE: &str = "sherpa-onnx-sense-voice";
pub const WHISPER_SLOTS: &[&str] = &[];
pub const TRANSDUCER_SLOTS: &[&str] = &["decoder", "joiner", "library", "tokens"];
pub const SENSE_VOICE_SLOTS: &[&str] = &["library", "tokens"];

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}
pub fn relative(value: &str) -> bool {
    // Portable package names: no traversal, drive/ADS, Windows aliases or
    // case-insensitive collisions. The manifest cannot list itself as a model.
    !value.is_empty()
        && value.len() <= 4096
        && value != MANIFEST
        && value.split('/').all(|part| {
            let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with(['.', ' '])
                && !part
                    .chars()
                    .any(|c| c.is_control() || "\\:<>\"|?*".contains(c))
                && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        })
}
pub trait PackageManifestExt {
    fn validate(&self, target: Target) -> Result<(), String>;
}
impl PackageManifestExt for PackageManifest {
    fn validate(&self, target: Target) -> Result<(), String> {
        if self.schema_version != 1
            || self.target != target
            || !text(&self.engine_version, 128)
            || !text(&self.model_name, 256)
            || !text(&self.model_version, 128)
            || !text(&self.license_ref, 4096)
            || self.quantization.as_ref().is_some_and(|v| !text(v, 128))
            || self.files.is_empty()
            || self.files.len() > 64
        {
            return Err("モデルmanifestの形式版・対象OS/CPU・必須情報が不正です".into());
        }
        let mut paths = BTreeSet::new();
        for file in &self.files {
            if !relative(&file.relative_path)
                || !paths.insert(file.relative_path.to_lowercase())
                || file
                    .expected_size
                    .is_some_and(|n| n == 0 || n > i64::MAX as u64)
                || file
                    .expected_hash
                    .as_ref()
                    .is_some_and(|v| !mon_core::hash::is_sha256_hex(v))
                || file.relative_path.eq_ignore_ascii_case(MANIFEST)
            {
                return Err("モデルmanifestのファイルパス・容量・SHA・重複が不正です".into());
            }
        }
        // A file cannot also be an ancestor directory, including case aliases.
        for path in &paths {
            let mut parent = path.as_str();
            while let Some((prefix, _)) = parent.rsplit_once('/') {
                if paths.contains(prefix) {
                    return Err("モデルファイルと親フォルダーの指定が衝突しています".into());
                }
                parent = prefix;
            }
        }
        let count = |role| self.files.iter().filter(|f| f.role == role).count();
        let roles = match self.engine {
            Engine::Whisper | Engine::Asr => vec![
                Role::Executable,
                Role::Asr,
                Role::AsrAsset,
                Role::Vad,
                Role::RuntimeLibrary,
                Role::Notice,
            ],
            Engine::Sherpa => vec![
                Role::Executable,
                Role::Segmentation,
                Role::SpeakerEmbedding,
                Role::RuntimeLibrary,
                Role::Notice,
            ],
            Engine::Llama => vec![
                Role::Executable,
                Role::Llm,
                Role::RuntimeLibrary,
                Role::Notice,
            ],
        };
        // Inference runs in the resident workers bundled with the app, so a
        // package needs no program of its own. Nemotron is the exception: its
        // executable role names the library that the helper loads. One is still
        // accepted elsewhere so that packages placed before #382 stay valid.
        let loads_own_library = self.engine == Engine::Sherpa
            && self
                .backend
                .as_ref()
                .is_some_and(|b| b.id == diarization::NEMO_SPEECH);
        if count(Role::Executable) > 1
            || (loads_own_library && count(Role::Executable) != 1)
            || count(Role::RuntimeLibrary) > 16
            || count(Role::Notice) > MAX_NOTICES
            || count(Role::Vad) > 1
            || self.files.iter().any(|f| !roles.contains(&f.role))
            || match self.engine {
                Engine::Whisper | Engine::Asr => count(Role::Asr) != 1,
                Engine::Sherpa => {
                    count(Role::Segmentation) != 1 || count(Role::SpeakerEmbedding) != 1
                }
                Engine::Llama => count(Role::Llm) != 1,
            }
        {
            return Err("エンジンに必要なモデル・実行ファイルの構成が一致しません".into());
        }
        validate_backend(self)
    }
}

fn validate_backend(manifest: &PackageManifest) -> Result<(), String> {
    if manifest.engine != Engine::Asr {
        if manifest.files.iter().any(|f| f.role == Role::AsrAsset) {
            return Err("ASR以外の構成にバックエンド固有ファイルがあります".into());
        }
        // A diarization backend only changes how the declared roles are run, so
        // it names no files of its own.
        return match &manifest.backend {
            None => Ok(()),
            Some(backend)
                if manifest.engine == Engine::Sherpa
                    && backend.files.is_empty()
                    && diarization::descriptor(Some(&backend.id)).is_ok() =>
            {
                Ok(())
            }
            Some(_) => Err("ASR以外の構成にバックエンド固有ファイルがあります".into()),
        };
    }
    let backend = manifest
        .backend
        .as_ref()
        .ok_or("ASRバックエンドがありません")?;
    let slots = match backend.id.as_str() {
        WHISPER => WHISPER_SLOTS,
        TRANSDUCER => TRANSDUCER_SLOTS,
        SENSE_VOICE => SENSE_VOICE_SLOTS,
        _ => return Err("未対応の文字起こしバックエンドです".into()),
    };
    if backend.files.keys().map(String::as_str).collect::<Vec<_>>() != slots {
        return Err("ASRモデルの必要ファイルが一致しません".into());
    }
    let mut paths = std::collections::BTreeSet::new();
    for (slot, path) in &backend.files {
        let role = if slot == "library" {
            Role::RuntimeLibrary
        } else {
            Role::AsrAsset
        };
        if !paths.insert(path)
            || !manifest
                .files
                .iter()
                .any(|f| &f.relative_path == path && f.role == role)
        {
            return Err("ASRモデルの参照・役割が一致しません".into());
        }
    }
    if manifest
        .files
        .iter()
        .any(|f| f.role == Role::AsrAsset && !paths.contains(&f.relative_path))
    {
        return Err("ASRモデルに未参照のファイルがあります".into());
    }
    Ok(())
}
