use super::*;
use crate::playback::{MeetingAudio, MeetingIntervalAudio};
use std::io::Read;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MeetingPlaybackMode {
    Mixed,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MeetingPlaybackRequest {
    pub(crate) meeting_id: String,
    pub(crate) mode: MeetingPlaybackMode,
    pub(crate) start_reference: Option<MeetingPlaybackStartReference>,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum MeetingPlaybackStartReference {
    Utterance {
        analysis_id: String,
        utterance_id: String,
        expected_content_hash: String,
        start_us: i64,
        end_us: i64,
    },
    DraftUtterance {
        request: DraftUtteranceAudioRequest,
    },
    Interval {
        start_us: i64,
        end_us: i64,
        expected_duration_us: i64,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MeetingIntervalRequest {
    pub(crate) meeting_id: String,
    pub(crate) mode: MeetingPlaybackMode,
    pub(crate) start_us: i64,
    pub(crate) end_us: i64,
    pub(crate) expected_duration_us: i64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MeetingAudioSummary {
    pub(crate) schema_version: u32,
    pub(crate) duration_us: i64,
    pub(crate) modes: Vec<MeetingPlaybackMode>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    interruptions: Vec<AudioInterruption>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioInterruption {
    start_us: i64,
    end_us: Option<i64>,
}

impl Storage {
    fn resolve_meeting_playback_start(
        &self,
        request: &MeetingPlaybackRequest,
        duration: i64,
    ) -> Result<Option<(String, i64, i64, String)>, String> {
        let Some(reference) = &request.start_reference else {
            return Ok(None);
        };
        let stamp = match reference {
            MeetingPlaybackStartReference::Utterance {
                analysis_id,
                utterance_id,
                expected_content_hash,
                start_us,
                end_us,
            } => {
                let stamp = self.resolve_utterance_audio_reference(
                    &request.meeting_id,
                    analysis_id,
                    utterance_id,
                )?;
                if stamp.1 != *start_us || stamp.2 != *end_us || stamp.3 != *expected_content_hash {
                    return Err("確認した発言と再生開始位置が一致しません".into());
                }
                stamp
            }
            MeetingPlaybackStartReference::DraftUtterance { request: draft } => {
                if draft.meeting_id != request.meeting_id {
                    return Err("分割発言と再生する会議が一致しません".into());
                }
                let track = self.resolve_draft_utterance_audio_reference(draft)?;
                (
                    track,
                    draft.expected_start_us,
                    draft.expected_end_us,
                    draft.expected_content_hash.clone(),
                )
            }
            MeetingPlaybackStartReference::Interval {
                start_us,
                end_us,
                expected_duration_us,
            } => {
                if *expected_duration_us != duration {
                    return Err(
                        "確認後に会議音声の時間が変更されました。区間を確認し直してください".into(),
                    );
                }
                (String::new(), *start_us, *end_us, String::new())
            }
        };
        if stamp.1 < 0
            || stamp.2 <= stamp.1
            || stamp.2 > duration
            || duration > 9_007_199_254_740_991
        {
            return Err("再生開始位置と会議音声の時間が一致しません".into());
        }
        Ok(Some(stamp))
    }

    pub(crate) fn meeting_audio_summary(
        &self,
        meeting: &str,
    ) -> Result<MeetingAudioSummary, String> {
        let plan = self.canonical_audio_plan(meeting)?;
        self.require_canonical_audio_available(meeting, &plan)?;
        let duration_us = plan.tracks[0].end_us;
        let db = self.connection.lock().map_err(|error| error.to_string())?;
        let mut query = db.prepare(
            "SELECT g.start_us,g.end_us FROM audio_gaps g JOIN meeting_audio_commits a ON g.track_id=a.track_id
             WHERE a.meeting_id=?1 AND g.reason_code='meeting_input_missing' ORDER BY g.start_us,g.end_us",
        ).map_err(|error| error.to_string())?;
        let mut interruptions = Vec::new();
        for gap in query
            .query_map([meeting], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| error.to_string())?
        {
            let (start_us, end_us) = gap.map_err(|error| error.to_string())?;
            if start_us >= 0 && start_us < end_us && end_us <= duration_us {
                if let Some(AudioInterruption {
                    end_us: Some(last), ..
                }) = interruptions.last_mut()
                {
                    if *last == start_us {
                        *last = end_us;
                        continue;
                    }
                }
                interruptions.push(AudioInterruption {
                    start_us,
                    end_us: Some(end_us),
                });
            }
        }
        let unknown: Option<String> = db.query_row(
            "SELECT json_extract(source_json,'$.wavRecovery.unknownGapFrames') FROM meeting_audio_commits WHERE meeting_id=?1",
            [meeting], |row| row.get(0),
        ).map_err(|error| error.to_string())?;
        let restored_manifest: Option<String> = if unknown.is_none() {
            db.query_row(
                "SELECT f.relative_path FROM meeting_audio_commits a JOIN file_assets f ON f.id=a.manifest_asset_id
                 WHERE a.meeting_id=?1 AND f.meeting_id=?1 AND a.source_json='{}' AND f.content_hash=?2",
                params![meeting,plan.manifest_hash], |row| row.get(0),
            ).optional().map_err(|error| error.to_string())?
        } else {
            None
        };
        drop(query);
        drop(db);
        let positions: Option<Vec<i64>> = if let Some(unknown) = unknown {
            serde_json::from_str(&unknown).ok()
        } else {
            restored_manifest.and_then(|relative| {
                let path = self.managed_path(Path::new(&relative)).ok()?;
                let dir = super::publication_files::Directory::open(path.parent()?).ok()?;
                let file = dir.required(path.file_name()?.to_str()?, false).ok()?;
                let mut bytes = Vec::new();
                file.take(crate::capture_manifest::MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
                if mon_core::hash::sha256_hex(&bytes) != plan.manifest_hash {
                    return None;
                }
                let document = crate::capture_manifest::decode_unique(&bytes).ok()?;
                serde_json::from_value(document["wavPublication"]["unknownGapFrames"].clone()).ok()
            })
        };
        if let Some(positions) = positions {
            interruptions.extend(positions.into_iter().filter_map(|frame| {
                let start_us = frame.checked_mul(1_000_000)? / 16_000;
                (0..=duration_us)
                    .contains(&start_us)
                    .then_some(AudioInterruption {
                        start_us,
                        end_us: None,
                    })
            }));
        }
        interruptions.sort_by_key(|gap| (gap.start_us, gap.end_us));
        Ok(MeetingAudioSummary {
            schema_version: 1,
            duration_us,
            modes: vec![MeetingPlaybackMode::Mixed],
            interruptions,
        })
    }

    pub(crate) fn prepare_meeting_interval_cancellable(
        &self,
        request: &MeetingIntervalRequest,
        cancelled: &impl Fn() -> bool,
    ) -> Result<MeetingIntervalAudio, String> {
        if request.start_us < 0
            || request.end_us <= request.start_us
            || request.end_us > request.expected_duration_us
            || request.expected_duration_us <= 0
            || request.expected_duration_us > 9_007_199_254_740_991
        {
            return Err("Markdownの再生区間・確認済み音声時間が不正です".into());
        }
        let audio = self.prepare_meeting_audio_cancellable(
            &MeetingPlaybackRequest {
                start_reference: None,
                meeting_id: request.meeting_id.clone(),
                mode: request.mode,
            },
            cancelled,
        )?;
        if audio.end_us != request.expected_duration_us {
            return Err(
                "確認後に会議音声の時間が変更されました。区間を確認し直してください".into(),
            );
        }
        if cancelled() {
            return Err("会議音声の準備を中止しました".into());
        }
        MeetingIntervalAudio::new(audio, request.start_us, request.end_us)
    }
    #[cfg(test)]
    pub(crate) fn prepare_meeting_audio(
        &self,
        request: &MeetingPlaybackRequest,
    ) -> Result<MeetingAudio, String> {
        self.prepare_meeting_audio_cancellable(request, &crate::test_support::never_cancelled)
    }

    pub(crate) fn prepare_meeting_audio_cancellable(
        &self,
        request: &MeetingPlaybackRequest,
        cancelled: &impl Fn() -> bool,
    ) -> Result<MeetingAudio, String> {
        if !matches!(request.mode, MeetingPlaybackMode::Mixed) {
            return Err("会議音声の再生方式が不正です".into());
        }
        let plan = self.canonical_audio_plan(&request.meeting_id)?;
        let track = &plan.tracks[0];
        let before = self.resolve_meeting_playback_start(request, track.end_us)?;
        let audio =
            self.prepare_meeting_track_audio_cancellable(&request.meeting_id, track, cancelled)?;
        if self.canonical_audio_plan(&request.meeting_id)? != plan
            || self.resolve_meeting_playback_start(request, track.end_us)? != before
        {
            return Err("再生準備中に会議音声の参照が変わりました".into());
        }
        MeetingAudio::with_rate(vec![audio], track.end_us, vec![], 16000)
    }
}
