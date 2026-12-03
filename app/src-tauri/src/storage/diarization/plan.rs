//! Saved diarization inputs and coverage validation shared by storage and the worker.
use crate::storage::model_profiles::jobs::{self as managed, Execution};
use crate::storage::{JobKind, JobSpec, KnownInput, MinutesJobRequest, RecordedAudioPlan};
use mon_core::job::TrackSettings;
use mon_models::engine::{resident::Snapshot, sherpa::SherpaConfig};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Policy {
    algorithm: String,
    windows: String,
}
impl Policy {
    pub(crate) fn fixed() -> Self {
        Self {
            algorithm: "sherpa_meeting_mix_v1".into(),
            windows: "native".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Parameters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) optimization_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resident_runtime: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) attribution_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) completion_after: Option<bool>,
    pub(crate) source: RecordedAudioPlan,
    pub(crate) engine: SherpaConfig,
    pub(crate) tracks: Vec<TrackSettings>,
    pub(crate) manual_assignment_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) known_input: Option<crate::storage::KnownInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) matching: Option<Policy>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Envelope {
    pub(crate) schema_version: u32,
    pub(crate) request: MinutesJobRequest,
    pub(crate) diarization: Parameters,
}

pub(crate) fn validate_attribution_policy(p: &Parameters) -> Result<(), String> {
    if p.resident_runtime.is_none()
        || p.optimization_version != Some(crate::current_formats::OPTIMIZATION)
    {
        return Err("未対応の処理最適化です".into());
    }
    if p.attribution_policy.as_deref() != Some("all_detected_v1") {
        return Err("話者割り当ての固定条件が不正です".into());
    }
    Ok(())
}

pub(crate) fn manual_assignment_hash(
    lineages: &std::collections::BTreeSet<String>,
) -> Result<String, String> {
    Ok(mon_core::hash::sha256_hex(
        serde_json::to_vec(lineages).map_err(|e| e.to_string())?,
    ))
}

pub(crate) fn validate(parameters: &Parameters) -> Result<&KnownInput, String> {
    validate_attribution_policy(parameters)?;
    if let Some(runtime) = &parameters.resident_runtime {
        runtime.accepts("sherpa")?;
    }
    let known = parameters
        .known_input
        .as_ref()
        .ok_or("固定保存区間がありません")?;
    known.validate(&parameters.source)?;
    if parameters.matching.as_ref() != Some(&Policy::fixed())
        || parameters.tracks.len() != parameters.source.tracks.len()
    {
        return Err("保存区間の話者分離条件が不正です".into());
    }
    for (track, settings) in parameters.source.tracks.iter().zip(&parameters.tracks) {
        parameters.engine.validate_settings(settings.num_speakers)?;
        if track.id != settings.track_id {
            return Err("保存区間の人数適用先が不正です".into());
        }
    }
    if parameters.source.tracks.len() != 1
        || parameters.source.tracks[0].kind != "processed"
        || known.runs.len() != 1
    {
        return Err("会議全体の共通音声が必要です".into());
    }
    for index in 0..known.runs.len() {
        run_frames(parameters, index)?;
    }
    Ok(known)
}

pub(crate) fn run_frames(parameters: &Parameters, index: usize) -> Result<u64, String> {
    let run = parameters
        .known_input
        .as_ref()
        .and_then(|known| known.runs.get(index))
        .ok_or("保存区間の位置が範囲外です")?;
    let rate = u64::from(
        parameters
            .source
            .tracks
            .get(run.track_index)
            .ok_or("保存区間の入力がありません")?
            .sample_rate,
    );
    if rate == 0 {
        return Err("保存区間の音声形式が不正です".into());
    }
    let frames = run
        .end_frame
        .checked_sub(run.first_frame)
        .and_then(|n| n.checked_mul(16000))
        .and_then(|n| n.checked_add(rate / 2))
        .ok_or("保存区間のフレームが範囲外です")?
        / rate;
    if frames == 0 || frames > u64::from((u32::MAX - 36) / 2) {
        return Err("保存区間用WAVのサイズ上限を超えています".into());
    }
    Ok(frames)
}

pub(crate) fn envelope(spec: &JobSpec) -> Result<Envelope, String> {
    let value: Envelope =
        serde_json::from_value(spec.parameters.clone()).map_err(|e| e.to_string())?;
    let known = validate(&value.diarization)?;
    if spec.kind != JobKind::Diarization
        || value.schema_version != crate::current_formats::DIARIZATION
        || value.request.meeting_id != spec.meeting_id
        || spec.total_units != Some(known.runs.len() as i64)
    {
        return Err("保存区間別の話者分離固定計画が不正です".into());
    }
    managed::validate(
        &spec.profile_snapshot,
        Execution::Sherpa(&value.diarization.engine),
    )?;
    Ok(value)
}

pub(crate) fn fixed_coverage(spec: &JobSpec) -> Result<(RecordedAudioPlan, KnownInput), String> {
    let value = envelope(spec)?;
    Ok((
        value.diarization.source,
        value.diarization.known_input.unwrap(),
    ))
}
