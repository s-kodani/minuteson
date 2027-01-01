//! Frozen speaker-diarization inputs and protocol metadata.
use super::diarization::{self, DiarizationBackend};
use mon_core::job::MAX_SPEAKERS;
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy)]
pub enum CaptureMode {
    Transient,
    Retained,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SherpaSettings {
    pub threads: u32,
    pub cluster_threshold_milli: u32,
    pub window_shift_milli: u32,
    pub min_duration_on_ms: u32,
    pub min_duration_off_ms: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SherpaConfig {
    /// The library that the Nemotron helper loads. For sherpa-onnx it is the
    /// CLI of a package placed before #382 and newer packages have none.
    /// Omitted when absent so that saved jobs and their hashes stay identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<Fingerprint>,
    pub segmentation_model: Fingerprint,
    pub embedding_model: Fingerprint,
    // Non-system dynamic libraries supplied with a native engine are part of
    // the fixed conditions too. Empty is appropriate for a static binary.
    pub runtime_libraries: Vec<Fingerprint>,
    pub threads: u32,
    // These integers avoid non-finite JSON/CLI floats and freeze every option.
    pub cluster_threshold_milli: u32,
    pub window_shift_milli: u32,
    pub min_duration_on_ms: u32,
    pub min_duration_off_ms: u32,
    /// `None` runs sherpa-onnx. Omitted when absent so that settings, hashes
    /// and jobs saved before other backends existed stay identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
}

impl SherpaConfig {
    /// The same inputs for another backend. `segmentation_model` then holds that
    /// backend's diarization model; the embedding model keeps its meaning.
    pub fn with_backend(mut self, backend: Option<String>) -> Result<Self, String> {
        self.backend = backend;
        self.validate_settings(None)?;
        Ok(self)
    }

    /// The backend that the saved `backend` field names.
    pub fn backend_kind(&self) -> Result<DiarizationBackend, String> {
        DiarizationBackend::from_saved(self.backend.as_deref())
    }

    pub fn descriptor(&self) -> Result<diarization::Descriptor, String> {
        Ok(self.backend_kind()?.descriptor())
    }

    pub fn from_fingerprints(
        executable: Option<Fingerprint>,
        segmentation_model: Fingerprint,
        embedding_model: Fingerprint,
        runtime_libraries: Vec<Fingerprint>,
        settings: SherpaSettings,
    ) -> Self {
        Self {
            executable,
            segmentation_model,
            embedding_model,
            runtime_libraries,
            threads: settings.threads,
            cluster_threshold_milli: settings.cluster_threshold_milli,
            window_shift_milli: settings.window_shift_milli,
            min_duration_on_ms: settings.min_duration_on_ms,
            min_duration_off_ms: settings.min_duration_off_ms,
            backend: None,
        }
    }
    /// `paths` are the segmentation and speaker embedding models.
    pub fn capture(
        executable: Option<&Path>,
        paths: [&Path; 2],
        libraries: &[&Path],
        settings: SherpaSettings,
        mode: CaptureMode,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        if libraries.len() > 16 {
            return Err("同梱ランタイムの指定が多すぎます".into());
        }
        let capture = |path: &Path| match mode {
            CaptureMode::Transient => Fingerprint::capture(path, cancelled),
            CaptureMode::Retained => Fingerprint::capture_retained(path, cancelled),
        };
        let config = Self::from_fingerprints(
            executable.map(capture).transpose()?,
            capture(paths[0])?,
            capture(paths[1])?,
            libraries
                .iter()
                .map(|p| capture(p))
                .collect::<Result<_, _>>()?,
            settings,
        );
        config.validate_settings(None)?;
        Ok(config)
    }
    pub fn validate(&self, num_speakers: Option<u32>) -> Result<(), String> {
        self.validate_settings(num_speakers)?;
        for proof in self.files() {
            if !proof.path.is_absolute()
                || proof
                    .path
                    .to_str()
                    .is_none_or(|s| s.contains(['\n', '\r']) || s.len() > 4096)
            {
                return Err("話者分離のモデル・実行ファイルパスが不正です".into());
            }
        }
        Ok(())
    }

    pub fn validate_settings(&self, num_speakers: Option<u32>) -> Result<(), String> {
        if self.runtime_libraries.len() > 16
            || !(1..=64).contains(&self.threads)
            || self.cluster_threshold_milli > 2000
            || !(1..=1000).contains(&self.window_shift_milli)
            || self.min_duration_on_ms > 60_000
            || self.min_duration_off_ms > 60_000
            || num_speakers.is_some_and(|n| !(1..=MAX_SPEAKERS).contains(&n))
        {
            return Err("話者分離の人数または固定設定が不正です".into());
        }
        if self.backend_kind()?.loads_own_library() && self.executable.is_none() {
            return Err("このモデルの実行に必要なライブラリがありません".into());
        }
        if self.descriptor()?.max_requested_speakers.is_none() && num_speakers.is_some() {
            return Err("このモデルでは話者数を指定できません".into());
        }
        Ok(())
    }

    pub fn files(&self) -> Vec<&Fingerprint> {
        let mut files: Vec<_> = self.executable.iter().collect();
        files.extend([&self.segmentation_model, &self.embedding_model]);
        files.extend(&self.runtime_libraries);
        files
    }

    pub fn verify(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        self.validate(None)?;
        for proof in self.files() {
            proof.verify(cancelled)?;
        }
        Ok(())
    }

    /// The settings that run: 0 stands for the default clustering threshold and minimum
    /// durations. The arguments, the output check and the analysis record use these.
    pub fn effective_settings(&self) -> SherpaSettings {
        let or = |value, default| if value == 0 { default } else { value };
        SherpaSettings {
            threads: self.threads,
            cluster_threshold_milli: or(self.cluster_threshold_milli, 500),
            window_shift_milli: self.window_shift_milli,
            min_duration_on_ms: or(self.min_duration_on_ms, 300),
            min_duration_off_ms: or(self.min_duration_off_ms, 500),
        }
    }

    // Source protocol (including config echo):
    // sherpa-onnx/csrc/{offline-speaker-diarization,fast-clustering-config}.cc
    // A changed CLI protocol must be explicitly supported, not guessed.
    pub fn expected_header(&self, num_speakers: Option<u32>) -> String {
        let effective = self.effective_settings();
        format!(
            "OfflineSpeakerDiarizationConfig(segmentation=OfflineSpeakerSegmentationModelConfig(pyannote=OfflineSpeakerSegmentationPyannoteModelConfig(model=\"{}\", window_shift_ratio={}), num_threads={}, debug=False, provider=\"cpu\"), embedding=SpeakerEmbeddingExtractorConfig(model=\"{}\", num_threads={}, debug=False, provider=\"cpu\"), clustering=FastClusteringConfig(num_clusters={}, threshold={}, compute_confidence=False), min_duration_on={}, min_duration_off={})",
            self.segmentation_model.path.display(), decimal(self.window_shift_milli),
            self.threads, self.embedding_model.path.display(), self.threads,
            num_speakers.map_or(-1, |n| n as i32), decimal(effective.cluster_threshold_milli),
            decimal(effective.min_duration_on_ms), decimal(effective.min_duration_off_ms)
        )
    }
}

pub fn decimal(milli: u32) -> String {
    if milli.is_multiple_of(1000) {
        (milli / 1000).to_string()
    } else {
        format!("{}.{:03}", milli / 1000, milli % 1000)
            .trim_end_matches('0')
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SherpaConfig {
        let file = Fingerprint {
            path: "/fixed".into(),
            size: 1,
            sha256: "a".repeat(64),
        };
        SherpaConfig::from_fingerprints(
            Some(file.clone()),
            file.clone(),
            file.clone(),
            vec![file],
            SherpaSettings {
                threads: 4,
                cluster_threshold_milli: 500,
                window_shift_milli: 100,
                min_duration_on_ms: 300,
                min_duration_off_ms: 500,
            },
        )
    }

    // Saved settings, fixed job inputs and their hashes must not change for
    // users who already prepared a sherpa-onnx model.
    #[test]
    fn a_config_without_a_backend_keeps_the_previous_bytes() {
        let file = format!(
            r#"{{"path":"/fixed","size":1,"sha256":"{}"}}"#,
            "a".repeat(64)
        );
        let previous = format!(
            r#"{{"executable":{file},"segmentationModel":{file},"embeddingModel":{file},"runtimeLibraries":[{file}],"threads":4,"clusterThresholdMilli":500,"windowShiftMilli":100,"minDurationOnMs":300,"minDurationOffMs":500}}"#
        );
        assert_eq!(serde_json::to_string(&config()).unwrap(), previous);
        assert_eq!(
            serde_json::from_str::<SherpaConfig>(&previous).unwrap(),
            config()
        );
        assert!(config().validate_settings(Some(50)).is_ok());
    }

    #[test]
    fn a_config_without_an_executable_omits_it() {
        let mut current = config();
        current.executable = None;
        let saved = serde_json::to_string(&current).unwrap();
        assert!(!saved.contains("executable"));
        assert_eq!(
            serde_json::from_str::<SherpaConfig>(&saved).unwrap(),
            current
        );
        assert_eq!(current.files().len(), 3);
    }

    #[test]
    fn a_model_that_decides_the_speaker_count_rejects_a_requested_one() {
        let nemo = config()
            .with_backend(Some(diarization::NEMO_SPEECH.into()))
            .unwrap();
        assert!(nemo.validate_settings(None).is_ok());
        assert_eq!(
            nemo.validate_settings(Some(2)).unwrap_err(),
            "このモデルでは話者数を指定できません"
        );
        assert!(config().with_backend(Some("unknown".into())).is_err());
    }
}
