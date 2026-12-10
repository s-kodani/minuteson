//! Saved worker identities. Installing a worker is a separate operation.
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Why saved processing without resident worker information cannot run. Only
/// earlier versions, which could launch the engines directly, saved it so.
pub const MISSING_RUNTIME: &str =
    "この処理は以前の形式で作成されたため実行できません。新しい処理として実行し直してください";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Accelerated {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing)]
    pub whisper_whole_input: Option<u32>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Snapshot {
    pub protocol: u32,
    pub engine: String,
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<Accelerated>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continuous_vad: bool,
    // The installed index advertises the protocol for admission. A saved job
    // already pins the worker bytes, and its format selects the entry point.
    #[serde(default, skip_serializing)]
    pub whisper_whole_input: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_continuous_vad_libraries: Option<std::collections::BTreeMap<String, String>>,
}
const WINDOWS_CONTINUOUS_VAD_LIBRARIES: [&str; 3] = [
    "lib/sherpa-onnx-c-api.dll",
    "lib/onnxruntime.dll",
    "lib/onnxruntime_providers_shared.dll",
];

impl Snapshot {
    pub fn validate(&self) -> Result<(), String> {
        let asr_binary = super::asr::worker_binary(&self.engine).map(|n| {
            if cfg!(windows) {
                format!("{n}.exe")
            } else {
                n.to_owned()
            }
        });
        let name = match self.engine.as_str() {
            #[cfg(windows)]
            "whisper" => "mon-whisper-worker.exe",
            #[cfg(windows)]
            "llama" => "mon-llama-worker.exe",
            #[cfg(windows)]
            "sherpa" => "mon-sherpa-worker.exe",
            #[cfg(not(windows))]
            "whisper" => "mon-whisper-worker",
            #[cfg(not(windows))]
            "llama" => "mon-llama-worker",
            #[cfg(not(windows))]
            "sherpa" => "mon-sherpa-worker",
            _ => asr_binary.as_deref().ok_or("未知の常駐推論エンジンです")?,
        };
        let accelerated_name = match self.engine.as_str() {
            "whisper" => "mon-whisper-vulkan-worker.exe",
            "llama" => "mon-llama-vulkan-worker.exe",
            _ => "",
        };
        if self
            .whisper_whole_input
            .is_some_and(|version| self.engine != "whisper" || !matches!(version, 1 | 2))
        {
            return Err("Whisper 全体入力ワーカーのプロトコルが不正です".into());
        }
        if let Some(gpu) = &self.gpu {
            if accelerated_name.is_empty()
                || gpu.name != accelerated_name
                || gpu.bytes == 0
                || gpu.bytes > 128 * 1024 * 1024
                || !mon_core::hash::is_sha256_hex(&gpu.sha256)
                || gpu
                    .whisper_whole_input
                    .is_some_and(|version| self.engine != "whisper" || !matches!(version, 1 | 2))
            {
                return Err("固定Vulkanワーカーの定義が不正です".into());
            }
        }
        // Saved worker names are portable provenance. Resolution still requires
        // the original binary; restoring a job never changes its OS or engine.
        let portable_name = match self.engine.as_str() {
            "whisper" => "mon-whisper-worker",
            "llama" => "mon-llama-worker",
            "sherpa" => "mon-sherpa-worker",
            _ => super::asr::worker_binary(&self.engine).unwrap_or(""),
        };
        let windows_vad = self.name == "mon-transducer-worker.exe";
        let valid_vad = match &self.windows_continuous_vad_libraries {
            Some(libraries) => {
                self.continuous_vad
                    && windows_vad
                    && libraries.len() == WINDOWS_CONTINUOUS_VAD_LIBRARIES.len()
                    && WINDOWS_CONTINUOUS_VAD_LIBRARIES.iter().all(|name| {
                        libraries
                            .get(*name)
                            .is_some_and(|hash| mon_core::hash::is_sha256_hex(hash))
                    })
            }
            None => !self.continuous_vad || self.name == "mon-transducer-worker",
        };
        if self.protocol != 1
            || !valid_vad
            || (self.continuous_vad && self.engine != "asr-transducer")
            || (self.name != name
                && self.name != portable_name
                && self.name != format!("{portable_name}.exe")
                && !(!accelerated_name.is_empty()
                    && self.name == accelerated_name
                    && self.gpu.is_none()))
            || self.bytes == 0
            || self.bytes > 128 * 1024 * 1024
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
        {
            return Err("固定した常駐ランタイムの定義が不正です".into());
        }
        Ok(())
    }
    pub fn accelerated(&self) -> Result<Self, String> {
        self.validate()?;
        let gpu = self.gpu.as_ref().ok_or("固定Vulkanワーカーがありません")?;
        Ok(Self {
            protocol: 1,
            engine: self.engine.clone(),
            name: gpu.name.clone(),
            bytes: gpu.bytes,
            sha256: gpu.sha256.clone(),
            gpu: None,
            continuous_vad: false,
            whisper_whole_input: gpu.whisper_whole_input,
            windows_continuous_vad_libraries: None,
        })
    }
    pub fn accepts(&self, kind: &str) -> Result<(), String> {
        self.validate()?;
        if kind != self.engine
            && !(self.engine == "sherpa" && kind == "embedding")
            && !(self.engine == "llama"
                && matches!(kind, "llama_tokenize" | "llama_prefix" | "llama_memory"))
        {
            return Err("ジョブと推論エンジンが一致しません".into());
        }
        Ok(())
    }
    pub fn resolve_from(
        &self,
        root: &Path,
        source: impl FnOnce() -> Result<PathBuf, String>,
    ) -> Result<Fingerprint, String> {
        self.validate()?;
        let cache = root.join("inference-runtimes");
        ensure_directory(&cache)?;
        let directory = cache.join(&self.sha256);
        ensure_directory(&directory)?;
        let path = directory.join(&self.name);
        if path.symlink_metadata().is_err() {
            let source = source()?;
            let proof = Fingerprint {
                path: source.clone(),
                size: self.bytes,
                sha256: self.sha256.clone(),
            };
            proof.verify(&|| false).map_err(|_| "このジョブに必要な固定版推論ワーカーがありません。対応するアプリのランタイムを復元してください".to_string())?;
            let temporary = directory.join(format!(".install-{}", uuid::Uuid::new_v4()));
            let install = (|| {
                let mut input = File::open(&source).map_err(|e| e.to_string())?;
                let mut options = OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(unix)]
                options.mode(0o700);
                let mut output = options.open(&temporary).map_err(|e| e.to_string())?;
                std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
                output.sync_all().map_err(|e| e.to_string())?;
                // The staging name is removed after publication. Verify its
                // bytes without retaining that name in the operation's final
                // verification set; resolve() retains the published file.
                let staged = Fingerprint::capture(&temporary, &|| false)?;
                if staged.size != self.bytes || staged.sha256 != self.sha256 {
                    return Err("配置中の推論ワーカーのハッシュが一致しません".into());
                }
                match std::fs::hard_link(&temporary, &path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.to_string()),
                }
                mon_native::fs::sync_directory(&directory)
            })();
            let _ = std::fs::remove_file(&temporary);
            install?;
        }
        let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || path.canonicalize().map_err(|e| e.to_string())? != path {
            return Err("固定版推論ワーカーの実体・実行権限が不正です".into());
        }
        #[cfg(unix)]
        if meta.permissions().mode() & 0o111 == 0 {
            return Err("固定版推論ワーカーの実行権限がありません".into());
        }
        let proof = Fingerprint {
            path,
            size: self.bytes,
            sha256: self.sha256.clone(),
        };
        proof.verify(&|| false)?;
        Ok(proof)
    }
}
pub fn ensure_directory(path: &Path) -> Result<(), String> {
    match std::fs::create_dir(path) {
        Ok(()) => {
            #[cfg(unix)]
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    if !path.symlink_metadata().map_err(|e| e.to_string())?.is_dir()
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("推論ランタイムの管理領域が不正です".into());
    }
    Ok(())
}

#[cfg(test)]
mod portable_metadata_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn installed_whisper_capability_is_specific_to_each_worker_and_not_saved() {
        let legacy = serde_json::json!({
            "protocol": 1,
            "engine": "whisper",
            "name": "mon-whisper-worker.exe",
            "bytes": 1024,
            "sha256": "a".repeat(64),
            "gpu": {
                "name": "mon-whisper-vulkan-worker.exe",
                "bytes": 2048,
                "sha256": "b".repeat(64)
            }
        });
        let saved: Snapshot = serde_json::from_value(legacy.clone()).unwrap();
        saved.validate().unwrap();
        assert_eq!(saved.whisper_whole_input, None);
        let mut index = legacy;
        index["whisperWholeInput"] = json!(1);
        let primary_only: Snapshot = serde_json::from_value(index.clone()).unwrap();
        primary_only.validate().unwrap();
        assert_eq!(primary_only.whisper_whole_input, Some(1));
        assert_eq!(
            primary_only.accelerated().unwrap().whisper_whole_input,
            None
        );

        index["gpu"]["whisperWholeInput"] = json!(2);
        let installed: Snapshot = serde_json::from_value(index).unwrap();
        installed.validate().unwrap();
        let accelerated = installed.accelerated().unwrap();
        assert_eq!(accelerated.whisper_whole_input, Some(2));
        assert_eq!(
            serde_json::to_vec(&installed).unwrap(),
            serde_json::to_vec(&saved).unwrap()
        );
        assert_eq!(
            serde_json::to_vec(&accelerated).unwrap(),
            serde_json::to_vec(&saved.accelerated().unwrap()).unwrap()
        );

        let mut invalid = installed;
        invalid.whisper_whole_input = Some(3);
        assert!(invalid.validate().is_err());
        invalid.whisper_whole_input = None;
        invalid.gpu.as_mut().unwrap().whisper_whole_input = Some(3);
        assert!(invalid.validate().is_err());
        invalid.gpu.as_mut().unwrap().whisper_whole_input = Some(1);
        invalid.engine = "llama".into();
        invalid.name = "mon-llama-worker.exe".into();
        invalid.gpu.as_mut().unwrap().name = "mon-llama-vulkan-worker.exe".into();
        assert!(invalid.validate().is_err());
    }
    #[test]
    fn continuous_vad_requires_the_exact_windows_library_set() {
        let mut snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "protocol": 1,
            "engine": "asr-transducer",
            "name": "mon-transducer-worker.exe",
            "bytes": 1024,
            "sha256": "a".repeat(64)
        }))
        .unwrap();
        snapshot.validate().unwrap();
        assert!(!snapshot.continuous_vad);
        snapshot.continuous_vad = true;
        assert!(snapshot.validate().is_err());
        snapshot.windows_continuous_vad_libraries = Some(
            WINDOWS_CONTINUOUS_VAD_LIBRARIES
                .into_iter()
                .map(|path| (path.to_string(), "b".repeat(64)))
                .collect(),
        );
        snapshot.validate().unwrap();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(
            serde_json::from_slice::<Snapshot>(&bytes).unwrap(),
            snapshot
        );
        snapshot.continuous_vad = false;
        assert!(snapshot.validate().is_err());
        snapshot.continuous_vad = true;
        snapshot
            .windows_continuous_vad_libraries
            .as_mut()
            .unwrap()
            .remove("lib/onnxruntime.dll");
        assert!(snapshot.validate().is_err());
        snapshot.name = "mon-transducer-worker".into();
        snapshot.windows_continuous_vad_libraries = None;
        snapshot.validate().unwrap();
    }

    #[test]
    fn cross_platform_worker_metadata_preserves_windows_gpu_and_rejects_protocol_two() {
        for engine in ["whisper", "llama", "sherpa"] {
            let mut saved = Snapshot {
                protocol: 1,
                engine: engine.into(),
                name: format!("mon-{engine}-worker.exe"),
                bytes: 1024,
                sha256: "a".repeat(64),
                gpu: None,
                continuous_vad: false,
                whisper_whole_input: None,
                windows_continuous_vad_libraries: None,
            };
            saved.validate().unwrap();
            if engine != "sherpa" {
                saved.gpu = Some(Accelerated {
                    name: format!("mon-{engine}-vulkan-worker.exe"),
                    bytes: 2048,
                    sha256: "b".repeat(64),
                    whisper_whole_input: None,
                });
                saved.validate().unwrap();
                let bytes = serde_json::to_vec(&saved).unwrap();
                assert_eq!(serde_json::from_slice::<Snapshot>(&bytes).unwrap(), saved);
            }
            saved.gpu = None;
            saved.protocol = 2;
            assert!(saved.validate().is_err());
        }
    }
}
