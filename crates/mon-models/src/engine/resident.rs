//! Saved worker identities. Installing a worker is a separate operation.
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Why saved processing without resident worker information cannot run. Only
/// earlier versions, which could launch the engines directly, saved it so.
pub const MISSING_RUNTIME: &str =
    "この処理は以前の形式で作成されたため実行できません。新しい処理として実行し直してください";

// The bundled C++ workers repeat these values; a test below compares them.
/// The longest audio of one utterance that the worker accepts, in seconds. The most
/// for a model is its default. Jobs saved by older versions have 15.
pub const UTTERANCE_SECONDS: std::ops::RangeInclusive<u64> = 10..=30;
/// The most 16 kHz frames of one transcription request.
pub const ASR_INPUT_FRAMES: u64 = 124 * 16_000;
/// The most 16 kHz frames of one speaker feature request.
pub const EMBEDDING_FRAMES: u64 = 30 * 16_000;
pub const SHERPA_ONNX_VERSION: &str = "1.13.8";

listed!(
    /// Which inference worker a saved identity names. Saved jobs and the
    /// runtime index hold [`WorkerEngine::id`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    WorkerEngine {
        AsrTransducer,
        Llama,
        Sherpa,
        Whisper
    }
);

listed!(
    /// A kind of request that a resident worker answers. The workers receive
    /// [`RequestKind::id`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    RequestKind {
        AsrTransducer,
        Embedding,
        Llama,
        LlamaMemory,
        LlamaPrefix,
        LlamaTokenize,
        Sherpa,
        Whisper
    }
);

/// Whether a request runs in the Vulkan worker of a job that has one. Only
/// Windows carries Vulkan workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuChoice {
    /// The same choice as the worker that the job has already started.
    AsStartedWorker,
    /// When the engine arguments ask for GPU layers.
    FromArguments,
    Never,
}

impl WorkerEngine {
    pub const fn id(self) -> &'static str {
        match self {
            Self::AsrTransducer => "asr-transducer",
            Self::Llama => "llama",
            Self::Sherpa => "sherpa",
            Self::Whisper => "whisper",
        }
    }

    pub fn from_id(id: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|engine| engine.id() == id)
            .ok_or_else(|| "未知の常駐推論エンジンです".into())
    }

    /// The name of the executable, without the suffix of the platform.
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::AsrTransducer => "mon-transducer-worker",
            Self::Llama => "mon-llama-worker",
            Self::Sherpa => "mon-sherpa-worker",
            Self::Whisper => "mon-whisper-worker",
        }
    }

    /// The name of its Vulkan worker, when it has one.
    pub const fn vulkan_name(self) -> Option<&'static str> {
        match self {
            Self::Llama => Some("mon-llama-vulkan-worker.exe"),
            Self::Whisper => Some("mon-whisper-vulkan-worker.exe"),
            Self::AsrTransducer | Self::Sherpa => None,
        }
    }

    /// Whether it may load DLLs from its own folder.
    pub const fn allows_libraries(self) -> bool {
        match self {
            Self::Llama | Self::Whisper => true,
            Self::AsrTransducer | Self::Sherpa => false,
        }
    }

    /// Whether the app still carries this worker. Whisper's is only named by
    /// saved jobs.
    pub const fn bundled(self) -> bool {
        match self {
            Self::AsrTransducer | Self::Llama | Self::Sherpa => true,
            Self::Whisper => false,
        }
    }

    /// The request that is named after the engine.
    pub const fn request(self) -> RequestKind {
        match self {
            Self::AsrTransducer => RequestKind::AsrTransducer,
            Self::Llama => RequestKind::Llama,
            Self::Sherpa => RequestKind::Sherpa,
            Self::Whisper => RequestKind::Whisper,
        }
    }
}

impl Serialize for WorkerEngine {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl RequestKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::AsrTransducer => "asr-transducer",
            Self::Embedding => "embedding",
            Self::Llama => "llama",
            Self::LlamaMemory => "llama_memory",
            Self::LlamaPrefix => "llama_prefix",
            Self::LlamaTokenize => "llama_tokenize",
            Self::Sherpa => "sherpa",
            Self::Whisper => "whisper",
        }
    }

    /// The engine whose worker answers it.
    pub const fn engine(self) -> WorkerEngine {
        match self {
            Self::AsrTransducer => WorkerEngine::AsrTransducer,
            Self::Llama | Self::LlamaMemory | Self::LlamaPrefix | Self::LlamaTokenize => {
                WorkerEngine::Llama
            }
            Self::Embedding | Self::Sherpa => WorkerEngine::Sherpa,
            Self::Whisper => WorkerEngine::Whisper,
        }
    }

    /// Whether it generates text, and so leaves the model and context resident.
    pub const fn generates(self) -> bool {
        match self {
            Self::Llama | Self::LlamaPrefix => true,
            Self::AsrTransducer
            | Self::Embedding
            | Self::LlamaMemory
            | Self::LlamaTokenize
            | Self::Sherpa
            | Self::Whisper => false,
        }
    }

    /// Whether the worker must read sample ranges of the common WAV.
    pub const fn reads_pcm_ranges(self) -> bool {
        match self {
            Self::Embedding | Self::Sherpa => true,
            Self::AsrTransducer
            | Self::Llama
            | Self::LlamaMemory
            | Self::LlamaPrefix
            | Self::LlamaTokenize
            | Self::Whisper => false,
        }
    }

    pub const fn gpu(self) -> GpuChoice {
        match self {
            Self::LlamaTokenize => GpuChoice::AsStartedWorker,
            Self::Llama | Self::LlamaPrefix => GpuChoice::FromArguments,
            // The memory estimate chooses the worker itself.
            Self::AsrTransducer
            | Self::Embedding
            | Self::LlamaMemory
            | Self::Sherpa
            | Self::Whisper => GpuChoice::Never,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Accelerated {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing)]
    pub whisper_whole_input: Option<u32>,
    /// DLLs that only this worker loads, besides all those of the CPU worker.
    /// Empty for a Vulkan worker in a single file, as earlier versions saved it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub libraries: BTreeMap<String, Library>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Library {
    pub bytes: u64,
    pub sha256: String,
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
    pub windows_continuous_vad_libraries: Option<BTreeMap<String, String>>,
    /// DLLs that the worker loads from its own folder, by file name. Empty for a
    /// worker in a single file, as every worker saved by earlier versions is.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub libraries: BTreeMap<String, Library>,
}
/// A lower-case DLL file name, with no folder in it.
fn library_name(name: &str) -> bool {
    name.len() <= 64
        && name.strip_suffix(".dll").is_some_and(|stem| {
            !stem.is_empty()
                && !stem.starts_with('.')
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.".contains(&b))
        })
}
fn valid_library((name, library): (&String, &Library)) -> bool {
    library_name(name)
        && library.bytes > 0
        && library.bytes <= 128 * 1024 * 1024
        && mon_core::hash::is_sha256_hex(&library.sha256)
}
const WINDOWS_CONTINUOUS_VAD_LIBRARIES: [&str; 3] = [
    "lib/sherpa-onnx-c-api.dll",
    "lib/onnxruntime.dll",
    "lib/onnxruntime_providers_shared.dll",
];

impl Snapshot {
    /// The engine that the saved `engine` field names.
    pub fn engine_kind(&self) -> Result<WorkerEngine, String> {
        WorkerEngine::from_id(&self.engine)
    }

    pub fn validate(&self) -> Result<(), String> {
        let engine = self.engine_kind()?;
        // Saved worker names are portable provenance. Resolution still requires
        // the original binary; restoring a job never changes its OS or engine.
        let portable_name = engine.binary_name();
        let name = if cfg!(windows) {
            format!("{portable_name}.exe")
        } else {
            portable_name.to_owned()
        };
        let accelerated_name = engine.vulkan_name().unwrap_or("");
        if self
            .whisper_whole_input
            .is_some_and(|version| engine != WorkerEngine::Whisper || !matches!(version, 1 | 2))
        {
            return Err("Whisper 全体入力ワーカーのプロトコルが不正です".into());
        }
        if let Some(gpu) = &self.gpu {
            if accelerated_name.is_empty()
                || gpu.name != accelerated_name
                || gpu.bytes == 0
                || gpu.bytes > 128 * 1024 * 1024
                || !mon_core::hash::is_sha256_hex(&gpu.sha256)
                || (!gpu.libraries.is_empty()
                    && (self.libraries.is_empty()
                        || self.libraries.len() + gpu.libraries.len() > 32
                        || !gpu.libraries.iter().all(valid_library)
                        || gpu
                            .libraries
                            .keys()
                            .any(|name| self.libraries.contains_key(name))))
                || gpu.whisper_whole_input.is_some_and(|version| {
                    engine != WorkerEngine::Whisper || !matches!(version, 1 | 2)
                })
            {
                return Err("固定Vulkanワーカーの定義が不正です".into());
            }
        }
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
        let valid_libraries = self.libraries.is_empty()
            || (engine.allows_libraries()
                && self.libraries.len() <= 32
                && self.libraries.iter().all(valid_library));
        if self.protocol != 1
            || !valid_libraries
            || !valid_vad
            || (self.continuous_vad && engine != WorkerEngine::AsrTransducer)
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
        let mut libraries = gpu.libraries.clone();
        if !libraries.is_empty() {
            libraries.extend(self.libraries.clone());
        }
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
            libraries,
        })
    }
    pub fn accepts(&self, kind: RequestKind) -> Result<(), String> {
        self.validate()?;
        if kind.engine() != self.engine_kind()? {
            return Err("ジョブと推論エンジンが一致しません".into());
        }
        Ok(())
    }
    /// Where the executable sits in the application's runtime folder. A worker
    /// with libraries has a folder of its own, because the engines ship DLLs
    /// that share names but not contents.
    pub fn bundled_path(&self) -> PathBuf {
        if self.libraries.is_empty() {
            PathBuf::from(&self.name)
        } else {
            Path::new(&self.engine).join(&self.name)
        }
    }
    /// The folder under `inference-runtimes` for exactly these files. A rebuilt
    /// library can leave the bytes of the executable unchanged.
    fn directory_name(&self) -> String {
        if self.libraries.is_empty() {
            return self.sha256.clone();
        }
        let mut files = self.sha256.clone();
        for (name, library) in &self.libraries {
            files.push_str(&format!("\n{name} {}", library.sha256));
        }
        mon_core::hash::sha256_hex(files.as_bytes())
    }
    /// The folders under `inference-runtimes` that a job with this worker uses.
    pub fn directory_names(&self) -> Result<Vec<String>, String> {
        let mut names = vec![self.directory_name()];
        if self.gpu.is_some() {
            names.push(self.accelerated()?.directory_name());
        }
        Ok(names)
    }
    /// Installs the worker under `root` unless it is already there, from the
    /// executable that `source` names and the libraries beside it.
    pub fn resolve_from(
        &self,
        root: &Path,
        source: impl FnOnce() -> Result<PathBuf, String>,
    ) -> Result<Fingerprint, String> {
        self.validate()?;
        let cache = root.join(mon_native::layout::INFERENCE_RUNTIMES);
        ensure_directory(&cache)?;
        let directory = cache.join(self.directory_name());
        ensure_directory(&directory)?;
        let files = self
            .libraries
            .iter()
            .map(|(name, library)| (name, library.bytes, &library.sha256))
            .chain([(&self.name, self.bytes, &self.sha256)])
            .collect::<Vec<_>>();
        let missing = files
            .iter()
            .filter(|(name, ..)| directory.join(name).symlink_metadata().is_err())
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let source = source()?;
            for (name, size, sha256) in missing {
                let from = if **name == self.name {
                    source.clone()
                } else {
                    source.with_file_name(name.as_str())
                };
                let original = Fingerprint {
                    path: from,
                    size: *size,
                    sha256: (*sha256).clone(),
                };
                install(&original, &directory, name)?;
            }
        }
        if !self.libraries.is_empty() {
            reject_unlisted_libraries(&directory, &self.libraries)?;
        }
        let mut executable = None;
        for (name, size, sha256) in files {
            let path = directory.join(name);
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
                size,
                sha256: sha256.clone(),
            };
            proof.verify(&|| false)?;
            // The executable comes last.
            executable = Some(proof);
        }
        executable.ok_or_else(|| "固定版推論ワーカーがありません".into())
    }
}
/// Copies one verified file of the application's runtime into `directory`.
fn install(source: &Fingerprint, directory: &Path, name: &str) -> Result<(), String> {
    source.verify(&|| false).map_err(|_| "このジョブに必要な固定版推論ワーカーがありません。対応するアプリのランタイムを復元してください".to_string())?;
    let path = directory.join(name);
    let temporary = directory.join(format!(".install-{}", uuid::Uuid::new_v4()));
    let installed = (|| {
        let mut input = File::open(&source.path).map_err(|e| e.to_string())?;
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o700);
        let mut output = options.open(&temporary).map_err(|e| e.to_string())?;
        std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        // The staging name is removed after publication. Verify its bytes
        // without retaining that name in the operation's final verification
        // set; resolve() retains the published file.
        let staged = Fingerprint::capture(&temporary, &|| false)?;
        if staged.size != source.size || staged.sha256 != source.sha256 {
            return Err("配置中の推論ワーカーのハッシュが一致しません".into());
        }
        match std::fs::hard_link(&temporary, &path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
        mon_native::fs::sync_directory(directory)
    })();
    let _ = std::fs::remove_file(&temporary);
    installed
}
/// ggml loads whichever CPU backend DLLs it finds beside the executable, so the
/// folder may hold no DLL other than the verified ones.
fn reject_unlisted_libraries(
    directory: &Path,
    libraries: &BTreeMap<String, Library>,
) -> Result<(), String> {
    for entry in std::fs::read_dir(directory).map_err(|e| e.to_string())? {
        let name = entry.map_err(|e| e.to_string())?.file_name();
        let name = name.to_string_lossy();
        if name.to_ascii_lowercase().ends_with(".dll") && !libraries.contains_key(name.as_ref()) {
            return Err("固定版推論ワーカーのフォルダーに想定外のライブラリがあります".into());
        }
    }
    Ok(())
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

    fn library(bytes: &[u8]) -> Library {
        Library {
            bytes: bytes.len() as u64,
            sha256: mon_core::hash::sha256_hex(bytes),
        }
    }

    /// The Windows CPU worker of llama.cpp and two of the DLLs it loads, written
    /// into `folder` the way the application ships them.
    fn with_libraries(folder: &Path) -> Snapshot {
        std::fs::create_dir_all(folder).unwrap();
        let write = |name: &str, bytes: &[u8]| {
            std::fs::write(folder.join(name), bytes).unwrap();
            library(bytes)
        };
        let executable = write("mon-llama-worker.exe", b"worker");
        let mut snapshot: Snapshot = serde_json::from_value(json!({
            "protocol": 1,
            "engine": "llama",
            "name": "mon-llama-worker.exe",
            "bytes": executable.bytes,
            "sha256": executable.sha256,
        }))
        .unwrap();
        snapshot.libraries = [
            ("ggml.dll".to_owned(), write("ggml.dll", b"ggml")),
            (
                "ggml-cpu-x64.dll".to_owned(),
                write("ggml-cpu-x64.dll", b"cpu backend"),
            ),
        ]
        .into();
        snapshot
    }

    #[test]
    fn a_worker_is_installed_with_its_libraries_in_a_folder_for_exactly_those_files() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let bundle = root.join("bundle");
        let snapshot = with_libraries(&bundle);
        assert_eq!(
            snapshot.bundled_path(),
            Path::new("llama").join("mon-llama-worker.exe")
        );
        let source = || Ok(bundle.join("mon-llama-worker.exe"));
        let installed = snapshot.resolve_from(&root, source).unwrap();
        let folder = installed.path.parent().unwrap();
        assert_eq!(
            std::fs::read(folder.join("ggml-cpu-x64.dll")).unwrap(),
            b"cpu backend"
        );
        // Installed files are enough; the application's copy is not read again.
        snapshot
            .resolve_from(&root, || panic!("already installed"))
            .unwrap();

        // A rebuilt library beside an unchanged executable is another runtime.
        let mut rebuilt = snapshot.clone();
        std::fs::write(bundle.join("ggml.dll"), b"rebuilt").unwrap();
        rebuilt
            .libraries
            .insert("ggml.dll".into(), library(b"rebuilt"));
        let second = rebuilt.resolve_from(&root, source).unwrap();
        assert_ne!(second.path.parent(), installed.path.parent());
        assert_eq!(std::fs::read(folder.join("ggml.dll")).unwrap(), b"ggml");
    }

    #[test]
    fn a_changed_added_or_unavailable_library_stops_the_worker() {
        for change in ["changed", "added", "unavailable"] {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().canonicalize().unwrap();
            let bundle = root.join("bundle");
            let snapshot = with_libraries(&bundle);
            let source = || Ok(bundle.join("mon-llama-worker.exe"));
            if change == "unavailable" {
                std::fs::write(bundle.join("ggml.dll"), b"else").unwrap();
            } else {
                let installed = snapshot.resolve_from(&root, source).unwrap();
                let folder = installed.path.parent().unwrap();
                // ggml loads every CPU backend it finds beside the executable.
                let name = if change == "changed" {
                    "ggml.dll"
                } else {
                    "ggml-cpu-other.DLL"
                };
                std::fs::write(folder.join(name), b"else").unwrap();
            }
            assert!(snapshot.resolve_from(&root, source).is_err(), "{change}");
        }
    }

    /// The Vulkan worker beside the CPU worker, with the one DLL only it loads.
    fn add_vulkan(snapshot: &mut Snapshot, folder: &Path) {
        std::fs::write(folder.join("mon-llama-vulkan-worker.exe"), b"gpu worker").unwrap();
        std::fs::write(folder.join("ggml-vulkan.dll"), b"vulkan backend").unwrap();
        let executable = library(b"gpu worker");
        snapshot.gpu = Some(Accelerated {
            name: "mon-llama-vulkan-worker.exe".into(),
            bytes: executable.bytes,
            sha256: executable.sha256,
            whisper_whole_input: None,
            libraries: [("ggml-vulkan.dll".to_owned(), library(b"vulkan backend"))].into(),
        });
    }

    #[test]
    fn only_the_vulkan_worker_is_installed_with_the_vulkan_backend() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let bundle = root.join("bundle");
        let mut snapshot = with_libraries(&bundle);
        add_vulkan(&mut snapshot, &bundle);
        let accelerated = snapshot.accelerated().unwrap();
        assert_eq!(
            accelerated.bundled_path(),
            Path::new("llama").join("mon-llama-vulkan-worker.exe")
        );
        let processor = snapshot
            .resolve_from(&root, || {
                Ok(bundle.join(snapshot.bundled_path().file_name().unwrap()))
            })
            .unwrap();
        let vulkan = accelerated
            .resolve_from(&root, || Ok(bundle.join("mon-llama-vulkan-worker.exe")))
            .unwrap();
        assert_ne!(processor.path.parent(), vulkan.path.parent());
        // ggml loads every backend beside the executable.
        assert!(!processor.path.with_file_name("ggml-vulkan.dll").exists());
        for name in ["ggml-vulkan.dll", "ggml-cpu-x64.dll", "ggml.dll"] {
            assert!(vulkan.path.with_file_name(name).exists(), "{name}");
        }
    }

    #[test]
    fn only_the_ggml_workers_that_load_libraries_list_them_as_plain_dll_names() {
        let temporary = tempfile::tempdir().unwrap();
        let snapshot = with_libraries(&temporary.path().join("bundle"));
        snapshot.validate().unwrap();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(
            serde_json::from_slice::<Snapshot>(&bytes).unwrap(),
            snapshot
        );
        for name in [
            "../ggml.dll",
            "sub/ggml.dll",
            "sub\\ggml.dll",
            "ggml.exe",
            ".dll",
            "GGML.dll",
        ] {
            let mut invalid = snapshot.clone();
            invalid.libraries.insert(name.into(), library(b"x"));
            assert!(invalid.validate().is_err(), "{name}");
        }
        let mut invalid = snapshot.clone();
        invalid.engine = "sherpa".into();
        invalid.name = "mon-sherpa-worker.exe".into();
        assert!(invalid.validate().is_err());

        let mut both = snapshot.clone();
        add_vulkan(&mut both, &temporary.path().join("bundle"));
        both.validate().unwrap();
        let bytes = serde_json::to_vec(&both).unwrap();
        assert_eq!(serde_json::from_slice::<Snapshot>(&bytes).unwrap(), both);
        let accelerated = both.accelerated().unwrap();
        accelerated.validate().unwrap();
        assert_eq!(accelerated.libraries.len(), snapshot.libraries.len() + 1);
        for name in ["../ggml-vulkan.dll", "ggml.dll"] {
            let mut invalid = both.clone();
            let gpu = invalid.gpu.as_mut().unwrap();
            gpu.libraries.insert(name.into(), library(b"x"));
            assert!(invalid.validate().is_err(), "{name}");
        }
        // The Vulkan worker's DLLs only add to those of the CPU worker.
        let mut alone = both.clone();
        alone.libraries.clear();
        assert!(alone.validate().is_err());
        // Earlier versions saved the Vulkan worker as a single file.
        both.gpu.as_mut().unwrap().libraries.clear();
        let single_file = both.accelerated().unwrap();
        assert!(single_file.libraries.is_empty());
        assert_eq!(
            single_file.bundled_path(),
            Path::new("mon-llama-vulkan-worker.exe")
        );
        assert!(!serde_json::to_string(&both.gpu)
            .unwrap()
            .contains("libraries"));
        // Workers saved by earlier versions have none, and are saved as before.
        let mut single = snapshot;
        single.libraries.clear();
        assert!(!serde_json::to_string(&single)
            .unwrap()
            .contains("libraries"));
        assert_eq!(single.bundled_path(), Path::new("mon-llama-worker.exe"));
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
                libraries: Default::default(),
            };
            saved.validate().unwrap();
            if engine != "sherpa" {
                saved.gpu = Some(Accelerated {
                    name: format!("mon-{engine}-vulkan-worker.exe"),
                    bytes: 2048,
                    sha256: "b".repeat(64),
                    whisper_whole_input: None,
                    libraries: Default::default(),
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

#[cfg(test)]
mod worker_list_tests {
    use super::*;
    use std::collections::BTreeSet;

    fn saved(engine: &str, name: &str) -> Snapshot {
        Snapshot {
            protocol: 1,
            engine: engine.into(),
            name: name.into(),
            bytes: 1,
            sha256: "a".repeat(64),
            gpu: None,
            continuous_vad: false,
            whisper_whole_input: None,
            windows_continuous_vad_libraries: None,
            libraries: Default::default(),
        }
    }

    #[test]
    fn saved_workers_of_every_engine_stay_valid_and_accept_their_own_requests() {
        // The engine and executable names that saved jobs hold.
        let engines = [
            (
                "asr-transducer",
                "mon-transducer-worker",
                &["asr-transducer"][..],
            ),
            (
                "llama",
                "mon-llama-worker",
                &["llama", "llama_memory", "llama_prefix", "llama_tokenize"],
            ),
            ("sherpa", "mon-sherpa-worker", &["embedding", "sherpa"]),
            ("whisper", "mon-whisper-worker", &["whisper"]),
        ];
        assert_eq!(
            WorkerEngine::ALL.map(WorkerEngine::id),
            engines.map(|engine| engine.0)
        );
        for (engine, binary, requests) in engines {
            for name in [binary.to_owned(), format!("{binary}.exe")] {
                let snapshot = saved(engine, &name);
                snapshot.validate().unwrap();
                for kind in RequestKind::ALL {
                    assert_eq!(
                        snapshot.accepts(kind).is_ok(),
                        requests.contains(&kind.id()),
                        "{engine} {}",
                        kind.id()
                    );
                }
            }
        }
        assert!(saved("future", "mon-future-worker").validate().is_err());
    }

    /// The request names that a C++ worker compares its `kind` with.
    fn compared_kinds(source: &str) -> BTreeSet<&str> {
        source
            .match_indices("kind")
            .filter_map(|(at, word)| {
                let rest = source[at + word.len()..].trim_start();
                let rest = rest
                    .strip_prefix("==")
                    .or_else(|| rest.strip_prefix("!="))?;
                rest.trim_start().strip_prefix('"')?.split('"').next()
            })
            .collect()
    }

    #[test]
    fn the_bundled_workers_and_their_build_know_the_same_requests_and_names() {
        let build = include_str!("../../../../tools/mon_inference_runtime.py");
        for engine in WorkerEngine::ALL {
            let source = match engine {
                WorkerEngine::AsrTransducer => Some(include_str!(
                    "../../../../probes/inference-worker/transducer-main.cpp"
                )),
                WorkerEngine::Llama => Some(include_str!(
                    "../../../../probes/inference-worker/llama-main.cpp"
                )),
                WorkerEngine::Sherpa => Some(include_str!(
                    "../../../../probes/inference-worker/sherpa.cpp"
                )),
                WorkerEngine::Whisper => None,
            };
            assert_eq!(source.is_some(), engine.bundled());
            let Some(source) = source else { continue };
            let requests: BTreeSet<_> = RequestKind::ALL
                .into_iter()
                .filter(|kind| kind.engine() == engine)
                .map(RequestKind::id)
                .collect();
            assert_eq!(compared_kinds(source), requests, "{}", engine.id());
            let named = format!("\"{}\": \"{}\"", engine.id(), engine.binary_name());
            assert!(build.contains(&named), "{named}");
        }
    }

    #[test]
    fn the_bundled_workers_repeat_the_same_limits_and_sherpa_version() {
        macro_rules! worker_source {
            ($name:literal) => {
                (
                    $name,
                    include_str!(concat!("../../../../probes/inference-worker/", $name)),
                )
            };
        }
        let asr_seconds = ASR_INPUT_FRAMES / 16_000;
        for ((name, source), expected) in [
            (
                worker_source!("transducer-continuous.hpp"),
                format!("model_seconds = {};", UTTERANCE_SECONDS.end()),
            ),
            (
                worker_source!("transducer-continuous.hpp"),
                format!("seconds < {} ||", UTTERANCE_SECONDS.start()),
            ),
            (
                worker_source!("transducer-main.cpp"),
                format!("end-first>{asr_seconds}ULL*16000)"),
            ),
            (
                worker_source!("pcm-input.hpp"),
                format!("end-mon_pcm_first>{asr_seconds}ULL*16000)"),
            ),
            (
                worker_source!("sherpa.cpp"),
                format!("end-first>{EMBEDDING_FRAMES})"),
            ),
            (
                worker_source!("sherpa.cpp"),
                format!("{{\"engineVersion\",\"{SHERPA_ONNX_VERSION}\"}}"),
            ),
            (
                worker_source!("sherpa-api.hpp"),
                format!("!= \"{SHERPA_ONNX_VERSION}\")"),
            ),
        ] {
            assert!(source.contains(&expected), "{name}: {expected}");
        }
    }
}
