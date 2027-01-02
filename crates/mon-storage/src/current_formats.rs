//! The only writable/readable application contracts. No implicit upgrades.
use serde_json::Value;
pub const TRANSCRIPTION: u32 = mon_contracts::JobKind::Transcription.format();
pub const CONTINUOUS_TRANSCRIPTION: u32 = 5;
pub const REAZON_CONTINUOUS_MODE: &str = "reazonSpeechContinuousVad";
pub const WHISPER_WHOLE_MODE: &str = "whisperWholeInput";
pub const DIARIZATION: u32 = mon_contracts::JobKind::Diarization.format();
pub const MINUTES: u32 = mon_contracts::JobKind::MinutesGeneration.format();
pub const VOICE: u32 = mon_contracts::JobKind::VoiceMatching.format();
pub const COMPLETION: u32 = mon_contracts::JobKind::SpeakerCompletion.format();
pub use mon_media::capture_manifest::{CAPTURE, LEGACY_CAPTURE};
pub const TRANSCRIPT_DRAFT: u32 = 4;
pub const BACKUP: u32 = crate::storage::BACKUP_FORMAT;
pub const OPTIMIZATION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuousMode {
    WhisperWholeInput,
    ReazonSpeechContinuousVad,
}

pub fn continuous_transcription(parameters: &Value) -> Option<ContinuousMode> {
    if parameters["schemaVersion"].as_u64() != Some(u64::from(CONTINUOUS_TRANSCRIPTION)) {
        return None;
    }
    match parameters["mode"].as_str() {
        Some(WHISPER_WHOLE_MODE) => Some(ContinuousMode::WhisperWholeInput),
        Some(REAZON_CONTINUOUS_MODE) => Some(ContinuousMode::ReazonSpeechContinuousVad),
        _ => None,
    }
}

pub fn job(kind: &str, parameters: &Value) -> Result<(), String> {
    let kind = kind
        .parse::<mon_contracts::JobKind>()
        .map_err(|_| "非対応のジョブ種別です".to_string())?;
    let expected = kind.format();
    let value = kind
        .parameter_path()
        .iter()
        .fold(parameters, |value, key| &value[*key]);
    if value.as_u64() != Some(u64::from(expected))
        && !(kind == mon_contracts::JobKind::Transcription
            && continuous_transcription(parameters).is_some())
    {
        return Err(format!(
            "非対応の{kind}ジョブ形式です。最新形式で新しく実行してください"
        ));
    }
    Ok(())
}

/// `job` が読む値だけを、元と同じ位置に持つ JSON を取り出す SQL の式。`kind` と `parameters` は列の名前。
/// 設定の全文（文字起こしの区間の一覧など）を Rust へ渡さずに、`job` と同じ判定をするために使う。
/// `->` は値を JSON のまま返すので、`5.0` や `true` を整数とみなさない。
pub fn job_format_sql(kind: &str, parameters: &str) -> String {
    let cases: String = mon_contracts::JobKind::ALL
        .iter()
        .map(|item| {
            let path = item.parameter_path();
            let mut value = format!("{parameters} -> '$.{}'", path.join("."));
            for (depth, key) in path.iter().enumerate().rev() {
                // 文字起こしは、形式の番号とモードの組で受け付ける（`continuous_transcription`）。
                let mode = if depth == 0 && *item == mon_contracts::JobKind::Transcription {
                    format!(",'mode',{parameters} -> '$.mode'")
                } else {
                    String::new()
                };
                value = format!("json_object('{key}',{value}{mode})");
            }
            format!(" WHEN '{item}' THEN {value}")
        })
        .collect();
    format!("CASE {kind}{cases} END")
}

pub fn optional<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_current_job_versions_are_accepted() {
        for (kind, current) in [
            ("transcription", TRANSCRIPTION),
            ("diarization", DIARIZATION),
            ("minutes_generation", MINUTES),
            ("voice_registration", VOICE),
            ("voice_matching", VOICE),
            ("speaker_completion", COMPLETION),
        ] {
            for version in 0..=current + 1 {
                let parameters = match kind {
                    "minutes_generation" => json!({"generation":{"schemaVersion":version}}),
                    "voice_registration" | "voice_matching" => {
                        json!({"voice":{"schemaVersion":version}})
                    }
                    "speaker_completion" => json!({"completion":{"schemaVersion":version}}),
                    _ => json!({"schemaVersion":version}),
                };
                assert_eq!(
                    job(kind, &parameters).is_ok(),
                    version == current,
                    "{kind} {version}"
                );
            }
            assert!(job(kind, &json!({})).is_err());
        }
    }
    #[test]
    fn transcription_v5_requires_one_of_the_schema_42_modes() {
        for mode in [WHISPER_WHOLE_MODE, REAZON_CONTINUOUS_MODE] {
            assert!(job("transcription", &json!({"schemaVersion":5,"mode":mode})).is_ok());
            assert!(job("transcription", &json!({"schemaVersion":5.0,"mode":mode})).is_err());
            assert!(job("transcription", &json!({"schemaVersion":6,"mode":mode})).is_err());
        }
        assert!(job(
            "transcription",
            &json!({"schemaVersion":5,"mode":"unknown"})
        )
        .is_err());
    }
    // 取り出した値だけでも、設定の全文と同じ判定と同じエラーになる。
    #[test]
    fn extracted_job_formats_are_judged_like_the_whole_parameters() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let sql = format!(
            "SELECT {} FROM (SELECT ?1 AS kind, ?2 AS parameters_json)",
            job_format_sql("kind", "parameters_json")
        );
        let runs = vec![json!({"startUs":0,"endUs":1}); 50];
        let (mut accepted, mut rejected) = (0, 0);
        for kind in mon_contracts::JobKind::ALL {
            for version in [
                "0",
                "1",
                "2",
                "3",
                "4",
                "5",
                "6",
                "9",
                "10",
                "-4",
                "4.0",
                "5.0",
                "4e0",
                "true",
                "null",
                "\"4\"",
                "[4]",
                "{\"schemaVersion\":4}",
                "18446744073709551616",
            ] {
                let version: Value = serde_json::from_str(version).unwrap();
                for mode in [
                    Value::Null,
                    json!(WHISPER_WHOLE_MODE),
                    json!(REAZON_CONTINUOUS_MODE),
                    json!("unknown"),
                    json!([WHISPER_WHOLE_MODE]),
                ] {
                    for parameters in [
                        json!({"schemaVersion":version,"mode":mode,"runs":runs}),
                        json!({"generation":{"schemaVersion":version},"mode":mode}),
                        json!({"voice":{"schemaVersion":version,"runs":runs}}),
                        json!({"completion":{"schemaVersion":version}}),
                        json!({"voice":4,"completion":[2],"generation":"9"}),
                        json!({"runs":runs}),
                        json!([version]),
                    ] {
                        let extracted: String = db
                            .query_row(
                                &sql,
                                rusqlite::params![kind.as_str(), parameters.to_string()],
                                |row| row.get(0),
                            )
                            .unwrap();
                        assert!(extracted.len() < 100, "{extracted}");
                        let whole = job(kind.as_str(), &parameters);
                        assert_eq!(
                            job(kind.as_str(), &serde_json::from_str(&extracted).unwrap()),
                            whole,
                            "{kind} {version} {mode}"
                        );
                        accepted += usize::from(whole.is_ok());
                        rejected += usize::from(whole.is_err());
                    }
                }
            }
        }
        assert!(accepted > 20 && rejected > 1_000, "{accepted} {rejected}");
    }

    #[test]
    fn fresh_database_and_current_draft_are_canonical() {
        let temp = tempfile::tempdir().unwrap();
        let storage = crate::storage::Storage::open(temp.path().to_owned()).unwrap();
        let draft = crate::storage::TranscriptDraftPayload::default();
        let value = serde_json::to_value(draft).unwrap();
        assert_eq!(value["schema_version"], TRANSCRIPT_DRAFT);
        for key in ["manual_speakers", "speaker_merges", "utterance_splits"] {
            assert_eq!(value[key], json!([]));
        }
        crate::storage::with_test_database(&storage, |db| {
            assert_eq!(
                db.query_row("SELECT max(version) FROM schema_migrations", [], |r| r
                    .get::<_, u32>(0))
                    .unwrap(),
                crate::storage::SCHEMA_VERSION as u32
            );
            assert!(!db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name IN ('edit_operations','transcript_edit_recovery','audio_upgrade_progress'))",
                [], |row| row.get::<_, bool>(0),
            ).unwrap());
        });
    }
}
