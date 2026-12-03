//! Persisted analysis-flow conditions. Parsing does not run inference or read model files.
use super::regeneration::Target;
use crate::diarization::sherpa::SherpaConfig;
use crate::storage::model_profiles::jobs::{Execution, Snapshot};
use crate::transcription::asr::AsrConfig;
use mon_core::job::{checked_speaker_counts, TrackSettings};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Plan {
    pub(crate) schema_version: u32,
    pub(crate) profile: String,
    pub(crate) whisper: AsrConfig,
    pub(crate) sherpa: SherpaConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) whisper_managed: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sherpa_managed: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) replacement: Option<Target>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) speaker_counts: Vec<TrackSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) speaker_counts_manifest: Option<String>,
}

// Pure saved-plan decoding: never checks model availability or starts a CLI.
pub(crate) fn saved_plan(value: serde_json::Value, profile: &str) -> Result<Plan, String> {
    let plan = crate::storage::schema_43::read_analysis_flow_plan(value)?;
    if plan.schema_version != 1
        || plan.profile != profile
        || !matches!(profile, "standard" | "high_accuracy")
    {
        return Err("未対応の工程条件です".into());
    }
    plan.whisper.validate_settings()?;
    plan.sherpa.validate_settings(None)?;
    if checked_speaker_counts(&plan.speaker_counts)? != plan.speaker_counts
        || plan.speaker_counts.is_empty() != plan.speaker_counts_manifest.is_none()
        || plan.speaker_counts_manifest.as_ref().is_some_and(|s| {
            s.len() != 64
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err("固定した話者数と保存音声の条件が不正です".into());
    }
    if let Some(target) = &plan.replacement {
        target.validate()?;
    }
    if let Some(s) = &plan.whisper_managed {
        s.validate(profile, &Execution::Asr(&plan.whisper))?;
    }
    if let Some(s) = &plan.sherpa_managed {
        s.validate(profile, &Execution::Sherpa(&plan.sherpa))?;
    }
    Ok(plan)
}
