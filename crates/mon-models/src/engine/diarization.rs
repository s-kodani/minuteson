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

pub const DESCRIPTORS: [Descriptor; 2] = [
    Descriptor {
        id: SHERPA_ONNX,
        max_requested_speakers: Some(MAX_REQUESTED_SPEAKERS),
        max_detected_speakers: MAX_SPEAKERS,
        uses_cluster_threshold: true,
    },
    Descriptor {
        id: NEMO_SPEECH,
        max_requested_speakers: None,
        max_detected_speakers: 8,
        uses_cluster_threshold: false,
    },
];

/// Resolve the saved backend field of a package, setting or fixed job input.
pub fn descriptor(backend: Option<&str>) -> Result<Descriptor, String> {
    let id = match backend {
        None => SHERPA_ONNX,
        Some(NEMO_SPEECH) => NEMO_SPEECH,
        Some(_) => return Err("未対応の話者分離バックエンドです".into()),
    };
    DESCRIPTORS
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| "未対応の話者分離バックエンドです".into())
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
