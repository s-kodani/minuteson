//! Locates native execution settings in a durable job input.
use mon_contracts::JobKind;
use serde_json::Value;

/// 固定入力のどこにネイティブモデルの実行条件があるかを表す。
#[derive(Clone, Copy)]
pub enum FixedModel {
    Asr,
    Sherpa(&'static str),
    Llama,
}

impl FixedModel {
    pub fn for_kind(kind: JobKind) -> Self {
        match kind {
            JobKind::Transcription => Self::Asr,
            JobKind::Diarization => Self::Sherpa("diarization"),
            JobKind::MinutesGeneration => Self::Llama,
            JobKind::VoiceRegistration | JobKind::VoiceMatching => Self::Sherpa("voice"),
            JobKind::SpeakerCompletion => Self::Sherpa("completion"),
        }
    }

    pub fn parameters(self, parameters: &Value) -> &Value {
        match self {
            Self::Asr => parameters,
            Self::Sherpa(group) => &parameters[group],
            Self::Llama => &parameters["generation"],
        }
    }
}
