//! Built-in adapters' frozen inputs and metadata.
use crate::manifest::{
    NEMO_TRANSDUCER, SENSE_VOICE, SENSE_VOICE_SLOTS, TRANSDUCER, TRANSDUCER_SLOTS,
};
use mon_contracts::Engine;
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Why a saved Whisper configuration cannot be used. Whisper support has
/// ended; the model settings pick SenseVoice Small after an update.
pub const LEGACY_WHISPER: &str = super::resident::MISSING_RUNTIME;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AsrConfig {
    /// The program of a package placed before #382. Inference runs in the
    /// resident worker, so newer packages have none. Omitted when absent so
    /// that saved jobs and their hashes stay identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<Fingerprint>,
    pub model: Fingerprint,
    pub vad_model: Option<Fingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vad_options: Option<super::vad::VadOptions>,
    pub threads: u32,
    pub use_gpu: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendBinding>,
}

impl AsrConfig {
    pub fn validate_settings(&self) -> Result<(), String> {
        let backend = BuiltIn::for_config(self)?;
        backend.validate(self)?;
        if let Some(options) = self.vad_options {
            options.validate()?;
            if !backend.descriptor().supports_vad_overlap && options.samples_overlap_ms != 0 {
                return Err("このバックエンドはVAD区間の重なりに対応していません".into());
            }
        }
        if !(1..=64).contains(&self.threads) {
            return Err("文字起こしのスレッド数が不正です".into());
        }
        Ok(())
    }
    pub fn verify(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        self.validate_settings()?;
        if let Some(executable) = &self.executable {
            executable.verify(cancelled)?;
        }
        self.model.verify(cancelled)?;
        if let Some(backend) = &self.backend {
            for file in backend.files.values() {
                file.verify(cancelled)?;
            }
        }
        if let Some(vad) = &self.vad_model {
            vad.verify(cancelled)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BackendPreferences {
    pub id: String,
    pub files: BTreeMap<String, String>,
}
impl BackendPreferences {
    pub fn validate(&self) -> Result<(), String> {
        let descriptor = descriptor(&self.id)?;
        if self.files.keys().map(String::as_str).collect::<Vec<_>>() != descriptor.slots {
            return Err("文字起こしバックエンドのファイル構成が不正です".into());
        }
        for path in self.files.values() {
            if !Path::new(path).is_absolute() || path.len() > 4096 || path.contains('\0') {
                return Err("文字起こしモデルの参照が不正です".into());
            }
        }
        Ok(())
    }
    pub fn capture(&self, cancelled: &impl Fn() -> bool) -> Result<BackendBinding, String> {
        self.validate()?;
        Ok(BackendBinding {
            id: self.id.clone(),
            files: self
                .files
                .iter()
                .map(|(k, p)| {
                    Ok((
                        k.clone(),
                        Fingerprint::capture_retained(Path::new(p), cancelled)?,
                    ))
                })
                .collect::<Result<_, String>>()?,
        })
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BackendBinding {
    pub id: String,
    pub files: BTreeMap<String, Fingerprint>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub id: &'static str,
    pub revision: u32,
    pub worker: &'static str,
    pub worker_binary: &'static str,
    pub slots: &'static [&'static str],
    pub supports_gpu: bool,
    pub supports_vad: bool,
    pub supports_vad_overlap: bool,
    /// Its longest speech is also the most that the setting can be: longer speech in one
    /// piece makes the model worse.
    pub default_vad: super::vad::VadOptions,
    pub max_input_seconds: u32,
}

#[derive(Clone, Copy)]
pub enum BuiltIn {
    Transducer,
    SenseVoice,
    NemoTransducer,
}

/// For the models that recognize 30 s of speech as well as a short utterance.
const LONG_SPEECH_VAD: super::vad::VadOptions = super::vad::VadOptions {
    enabled: true,
    threshold_milli: 500,
    min_speech_duration_ms: 250,
    min_silence_duration_ms: 500,
    max_speech_duration_s: 30,
    speech_pad_ms: 200,
    samples_overlap_ms: 0,
};

impl BuiltIn {
    pub const ALL: [Self; 3] = [Self::Transducer, Self::SenseVoice, Self::NemoTransducer];

    fn lookup(id: &str) -> Result<Self, String> {
        match id {
            TRANSDUCER => Ok(Self::Transducer),
            SENSE_VOICE => Ok(Self::SenseVoice),
            NEMO_TRANSDUCER => Ok(Self::NemoTransducer),
            _ => Err("未対応の文字起こしバックエンドです".into()),
        }
    }

    /// A configuration without a backend is the one that Whisper used. It is
    /// kept only to read saved settings and jobs; nothing can run it.
    fn for_config(config: &AsrConfig) -> Result<Self, String> {
        match &config.backend {
            Some(backend) => Self::lookup(&backend.id),
            None => Err(LEGACY_WHISPER.into()),
        }
    }

    pub fn descriptor(self) -> Descriptor {
        match self {
            Self::Transducer => Descriptor {
                id: TRANSDUCER,
                revision: 1,
                worker: "asr-transducer",
                worker_binary: "mon-transducer-worker",
                slots: TRANSDUCER_SLOTS,
                supports_gpu: false,
                supports_vad: true,
                supports_vad_overlap: false,
                default_vad: super::vad::VadOptions {
                    // Its guide says up to 30 s, but it leaves out whole sentences of
                    // speech that is longer than about 15 s.
                    max_speech_duration_s: 15,
                    ..LONG_SPEECH_VAD
                },
                max_input_seconds: 30,
            },
            // The same resident worker and VAD as the transducer; only the
            // recognizer differs (one model file, language detected by the model).
            Self::SenseVoice => Descriptor {
                id: SENSE_VOICE,
                default_vad: LONG_SPEECH_VAD,
                slots: SENSE_VOICE_SLOTS,
                ..Self::Transducer.descriptor()
            },
            // The same files as the transducer in the NeMo layout (Haas).
            Self::NemoTransducer => Descriptor {
                id: NEMO_TRANSDUCER,
                default_vad: LONG_SPEECH_VAD,
                ..Self::Transducer.descriptor()
            },
        }
    }

    pub fn validate(self, config: &AsrConfig) -> Result<(), String> {
        match self {
            Self::Transducer | Self::NemoTransducer => validate_transducer(config),
            Self::SenseVoice => validate_sense_voice(config),
        }
    }
}

pub fn descriptor(id: &str) -> Result<Descriptor, String> {
    Ok(BuiltIn::lookup(id)?.descriptor())
}

fn validate_transducer(c: &AsrConfig) -> Result<(), String> {
    let b = c.backend.as_ref().ok_or("ASRモデル構成がありません")?;
    if b.files.keys().map(String::as_str).collect::<Vec<_>>() != TRANSDUCER_SLOTS || c.use_gpu {
        return Err("Transducerのファイル構成またはCPU設定が不正です".into());
    }
    Ok(())
}

fn validate_sense_voice(c: &AsrConfig) -> Result<(), String> {
    let b = c.backend.as_ref().ok_or("ASRモデル構成がありません")?;
    if b.files.keys().map(String::as_str).collect::<Vec<_>>() != SENSE_VOICE_SLOTS || c.use_gpu {
        return Err("SenseVoiceのファイル構成またはCPU設定が不正です".into());
    }
    Ok(())
}

pub fn engine(config: &AsrConfig) -> Engine {
    if config.backend.is_some() {
        Engine::Asr
    } else {
        Engine::Whisper
    }
}

/// Resolve a fixed built-in worker identity independently of its launcher.
pub fn worker_binary(worker: &str) -> Option<&'static str> {
    BuiltIn::ALL
        .into_iter()
        .map(BuiltIn::descriptor)
        .find(|d| d.worker == worker)
        .map(|d| d.worker_binary)
}
