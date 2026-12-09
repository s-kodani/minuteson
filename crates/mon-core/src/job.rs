//! Durable job inputs, status, and checkpoint hashes shared by storage and runtime.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub mod minutes;
pub mod notification;

pub use mon_contracts::{JobKind, JobState, PauseReason};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSpec {
    pub meeting_id: String,
    pub kind: JobKind,
    pub operation_id: String,
    pub input_analysis_id: Option<String>,
    pub input_hash: String,
    pub profile_snapshot: Value,
    pub parameters: Value,
    pub total_units: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExecutionProgress {
    pub phase: String,
    pub completed: usize,
    pub total: usize,
    pub phase_completed: usize,
    pub phase_total: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct JobSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_progress: Option<ExecutionProgress>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whisper_whole_input: bool,
    pub id: String,
    pub meeting_id: String,
    pub kind: JobKind,
    pub state: JobState,
    pub operation_id: String,
    pub input_hash: String,
    pub spec_hash: String,
    pub completed_units: i64,
    pub total_units: Option<i64>,
    pub error_code: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub output_analysis_id: Option<String>,
    pub pause_reason: Option<PauseReason>,
    pub retry_of_job_id: Option<String>,
    pub attempt: i64,
}

pub fn fixed_spec_hash(
    spec: &JobSpec,
    source: Option<&str>,
    attempt: i64,
) -> Result<String, String> {
    match source {
        None if attempt == 1 => Ok(hash_bytes(
            b"mon-job-spec-v1",
            &serde_json::to_vec(spec).map_err(|e| e.to_string())?,
        )),
        Some(source) if attempt > 1 => Ok(hash_bytes(
            b"mon-job-retry-spec-v1",
            &serde_json::to_vec(&(spec, source, attempt)).map_err(|e| e.to_string())?,
        )),
        _ => Err("処理の再試行情報が不正です".into()),
    }
}

pub fn hash_bytes(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes);
    crate::hash::sha256_output_hex(hasher.finalize())
}

pub fn checkpoint_hash(spec_hash: &str, units: i64, json: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mon-job-checkpoint-v1");
    hasher.update(spec_hash.as_bytes());
    hasher.update(units.to_be_bytes());
    hasher.update(json.as_bytes());
    crate::hash::sha256_output_hex(hasher.finalize())
}

pub fn is_markdown(spec: &JobSpec) -> bool {
    spec.kind == JobKind::MinutesGeneration
        && matches!(
            spec.parameters["generation"]["schemaVersion"].as_u64(),
            Some(9)
        )
}

/// 話者分離の出力と、保存済みの人数指定を読むときの上限。
/// 以前は100人まで指定できたため、保存済みの値の読み取りはこの上限を保つ。
pub const MAX_SPEAKERS: u32 = 100;
/// 画面から新しく指定できる会議全体の話者数の上限（1〜10人はタイル、11〜50人は入力欄）。
pub const MAX_REQUESTED_SPEAKERS: u32 = 50;

/// 保存済みの人数指定を読むときの検査。新しい指定には使わない。
pub fn validate_speaker_count(count: Option<u32>) -> Result<(), String> {
    if count.is_some_and(|n| !(1..=MAX_SPEAKERS).contains(&n)) {
        return Err("話者数は1〜100人、または自動で指定してください".into());
    }
    Ok(())
}

/// 録音の開始・音声の取り込み・解析のやり直しで新しく受け取る人数指定の検査。
pub fn validate_requested_speaker_count(count: Option<u32>) -> Result<(), String> {
    if count.is_some_and(|n| !(1..=MAX_REQUESTED_SPEAKERS).contains(&n)) {
        return Err("話者数は1〜50人、または自動で指定してください".into());
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TrackSettings {
    pub track_id: String,
    pub num_speakers: Option<u32>,
}

pub fn checked_speaker_counts(values: &[TrackSettings]) -> Result<Vec<TrackSettings>, String> {
    if values.len() > 1
        || values.iter().any(|v| {
            v.track_id.is_empty()
                || v.track_id.len() > 256
                || v.track_id.contains('\0')
                || v.num_speakers
                    .is_some_and(|n| !(1..=MAX_SPEAKERS).contains(&n))
        })
    {
        return Err("会議全体の話者数は1〜100人、または自動で指定してください".into());
    }
    let mut result = values.to_vec();
    result.sort_by(|a, b| a.track_id.cmp(&b.track_id));
    if result.windows(2).any(|w| w[0].track_id == w[1].track_id) {
        return Err("話者数を指定する音声が重複しています".into());
    }
    result.retain(|v| v.num_speakers.is_some());
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReviewRange {
    pub track_id: String,
    pub start_us: i64,
    pub end_us: i64,
    pub reason: String,
}

#[cfg(test)]
mod speaker_count_tests {
    use super::*;

    #[test]
    fn new_requests_accept_one_to_fifty_or_automatic() {
        assert!(validate_requested_speaker_count(None).is_ok());
        for count in [1, 10, 11, 50] {
            assert!(
                validate_requested_speaker_count(Some(count)).is_ok(),
                "{count}"
            );
        }
        for count in [0, 51, 100, u32::MAX] {
            assert!(
                validate_requested_speaker_count(Some(count)).is_err(),
                "{count}"
            );
        }
    }

    #[test]
    fn saved_counts_keep_the_former_limit_of_one_hundred() {
        for count in [1, 50, 51, 100] {
            assert!(validate_speaker_count(Some(count)).is_ok(), "{count}");
            let saved = [TrackSettings {
                track_id: "track".into(),
                num_speakers: Some(count),
            }];
            assert!(checked_speaker_counts(&saved).is_ok(), "{count}");
        }
        for count in [0, 101] {
            assert!(validate_speaker_count(Some(count)).is_err(), "{count}");
        }
    }
}
