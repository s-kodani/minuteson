//! Frozen speaker-diarization inputs and protocol metadata.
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
    pub executable: Fingerprint,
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
}

impl SherpaConfig {
    pub fn from_fingerprints(
        executable: Fingerprint,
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
        }
    }
    pub fn capture(
        paths: [&Path; 3],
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
            capture(paths[0])?,
            capture(paths[1])?,
            capture(paths[2])?,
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
        Ok(())
    }

    pub fn files(&self) -> Vec<&Fingerprint> {
        let mut files = vec![
            &self.executable,
            &self.segmentation_model,
            &self.embedding_model,
        ];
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

    // Source protocol (including config echo):
    // sherpa-onnx/csrc/{offline-speaker-diarization,fast-clustering-config}.cc
    // A changed CLI protocol must be explicitly supported, not guessed.
    pub fn expected_header(&self, num_speakers: Option<u32>) -> String {
        format!(
            "OfflineSpeakerDiarizationConfig(segmentation=OfflineSpeakerSegmentationModelConfig(pyannote=OfflineSpeakerSegmentationPyannoteModelConfig(model=\"{}\", window_shift_ratio={}), num_threads={}, debug=False, provider=\"cpu\"), embedding=SpeakerEmbeddingExtractorConfig(model=\"{}\", num_threads={}, debug=False, provider=\"cpu\"), clustering=FastClusteringConfig(num_clusters={}, threshold={}, compute_confidence=False), min_duration_on={}, min_duration_off={})",
            self.segmentation_model.path.display(), decimal(self.window_shift_milli),
            self.threads, self.embedding_model.path.display(), self.threads,
            num_speakers.map_or(-1, |n| n as i32), decimal(if self.cluster_threshold_milli==0 {500}else{self.cluster_threshold_milli}),
            decimal(if self.min_duration_on_ms==0 {300}else{self.min_duration_on_ms}), decimal(if self.min_duration_off_ms==0 {500}else{self.min_duration_off_ms})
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
