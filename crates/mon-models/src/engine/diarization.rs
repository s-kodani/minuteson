//! What each speaker-diarization backend can do. A model package names its
//! backend in the manifest; screens and jobs read these values instead of
//! branching on model names.
use mon_core::job::{MAX_REQUESTED_SPEAKERS, MAX_SPEAKERS};
use serde::Serialize;

/// The upstream sherpa-onnx CLI. Packages and settings without a backend use it,
/// so this ID is never stored.
pub const SHERPA_ONNX: &str = "sherpa-onnx";
/// NeMo-Speech.cpp running an end-to-end diarization model (Nemotron).
pub const NEMO_SPEECH: &str = "nemo-speech-diarization";

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub id: &'static str,
    /// Largest speaker count a person can request. `None`: the count cannot be
    /// chosen and the model always decides it.
    pub max_requested_speakers: Option<u32>,
    /// Largest number of speakers a result can contain.
    pub max_detected_speakers: u32,
    /// Whether the automatic speaker-merging strength changes the result.
    pub uses_cluster_threshold: bool,
}

listed!(
    /// Who separates the speakers. A package names it in its manifest, and saved
    /// settings and jobs carry the same `backend` field.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    DiarizationBackend {
        SherpaOnnx,
        NemoSpeech
    }
);

impl DiarizationBackend {
    /// The backend that a saved `backend` field names.
    pub fn from_saved(id: Option<&str>) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|backend| backend.saved_id() == id)
            .ok_or_else(|| "未対応の話者分離バックエンドです".into())
    }

    /// The `backend` field that packages, settings and jobs save.
    pub const fn saved_id(self) -> Option<&'static str> {
        match self {
            Self::SherpaOnnx => None,
            Self::NemoSpeech => Some(NEMO_SPEECH),
        }
    }

    pub const fn descriptor(self) -> Descriptor {
        match self {
            Self::SherpaOnnx => Descriptor {
                id: SHERPA_ONNX,
                max_requested_speakers: Some(MAX_REQUESTED_SPEAKERS),
                max_detected_speakers: MAX_SPEAKERS,
                uses_cluster_threshold: true,
            },
            Self::NemoSpeech => Descriptor {
                id: NEMO_SPEECH,
                max_requested_speakers: None,
                max_detected_speakers: 8,
                uses_cluster_threshold: false,
            },
        }
    }

    /// Whether the executable of a package is a library that the helper of this
    /// backend loads. Without it the package cannot run.
    pub const fn loads_own_library(self) -> bool {
        match self {
            Self::SherpaOnnx => false,
            Self::NemoSpeech => true,
        }
    }

    /// Whether it runs in the resident worker that the app carries.
    pub const fn uses_resident_worker(self) -> bool {
        match self {
            Self::SherpaOnnx => true,
            Self::NemoSpeech => false,
        }
    }

    /// Whether a saved result records the device and preset that ran.
    pub const fn records_execution(self) -> bool {
        match self {
            Self::SherpaOnnx => false,
            Self::NemoSpeech => true,
        }
    }

    /// The engine name in the record of a meeting's analysis.
    pub const fn record_name(self) -> &'static str {
        match self {
            Self::SherpaOnnx => "sherpa-onnx",
            Self::NemoSpeech => "nemo-speech",
        }
    }
}

/// What screens receive about each backend.
pub fn descriptors() -> [Descriptor; DiarizationBackend::ALL.len()] {
    DiarizationBackend::ALL.map(DiarizationBackend::descriptor)
}

/// Resolve the saved backend field of a package, setting or fixed job input.
pub fn descriptor(backend: Option<&str>) -> Result<Descriptor, String> {
    DiarizationBackend::from_saved(backend).map(DiarizationBackend::descriptor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_backend_declares_its_speaker_limits() {
        let sherpa = descriptor(None).unwrap();
        assert_eq!(sherpa.max_requested_speakers, Some(50));
        assert_eq!(sherpa.max_detected_speakers, 100);
        assert!(sherpa.uses_cluster_threshold);
        let nemo = descriptor(Some(NEMO_SPEECH)).unwrap();
        assert_eq!(nemo.max_requested_speakers, None);
        assert_eq!(nemo.max_detected_speakers, 8);
        assert!(!nemo.uses_cluster_threshold);
        // The default is expressed by omission, never by its ID.
        assert!(descriptor(Some(SHERPA_ONNX)).is_err());
        assert!(descriptor(Some("unknown")).is_err());
    }

    #[test]
    fn every_backend_is_named_by_the_saved_field_that_it_came_from() {
        // Saved packages, settings and jobs hold these values.
        for (saved, backend) in [
            (None, DiarizationBackend::SherpaOnnx),
            (Some(NEMO_SPEECH), DiarizationBackend::NemoSpeech),
        ] {
            assert_eq!(DiarizationBackend::from_saved(saved), Ok(backend));
            assert_eq!(backend.saved_id(), saved);
        }
        assert_eq!(DiarizationBackend::ALL.len(), 2);
    }

    #[test]
    fn screens_receive_camel_case_values() {
        assert_eq!(
            serde_json::to_value(descriptor(Some(NEMO_SPEECH)).unwrap()).unwrap(),
            serde_json::json!({
                "id": "nemo-speech-diarization",
                "maxRequestedSpeakers": null,
                "maxDetectedSpeakers": 8,
                "usesClusterThreshold": false,
            })
        );
    }
}
