use super::*;
use crate::playback::{MeetingAudio, MeetingIntervalAudio};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MeetingPlaybackMode {
    Mixed,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeetingPlaybackRequest {
    pub meeting_id: String,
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
pub struct MeetingIntervalRequest {
    pub meeting_id: String,
    pub(crate) mode: MeetingPlaybackMode,
    pub(crate) start_us: i64,
    pub(crate) end_us: i64,
    pub(crate) expected_duration_us: i64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingAudioSummary {
    pub(crate) schema_version: u32,
    pub(crate) duration_us: i64,
    pub(crate) modes: Vec<MeetingPlaybackMode>,
}

/// 会議一覧の1行。会議の保存形式（`Meeting`、バックアップの指紋の元）は変えず、
/// 一覧の読み取り専用の値だけを横に足す。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingListItem {
    #[serde(flatten)]
    pub meeting: Meeting,
    /// 会議音声の長さ（マイクロ秒）。音声がない・削除済み・読み取れないときは `None`。
    pub audio_duration_us: Option<i64>,
}

impl Storage {
    /// 一覧用に、各会議の音声の長さを `meeting_audio_summary` と同じ出どころ
    /// （保存済みの正式な音声の記録 `audio_chunks.end_us`）から求める。
    /// 一覧は会議の数だけ繰り返すため、記録は1回のクエリでまとめて読む。WAV の中身も
    /// 音声ファイルも開かない（ファイルの有無は `get_meeting_list_diagnostics` が示す）。
    /// 削除済み・削除処理中・復元で使えない音声の会議は `None` にする。
    pub fn list_meeting_items(&self) -> Result<Vec<MeetingListItem>, String> {
        let meetings = self.list_meetings()?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let durations = super::meeting_audio::stored_durations(&db)?;
        // 削除・救出の記録を読めないときは、どの会議の音声も使えるとはみなさない。
        let claimed = super::deletion::audio::Claimed::read(&db).ok();
        Ok(meetings
            .into_iter()
            .map(|meeting| {
                let audio_duration_us = durations.get(&meeting.id).copied().filter(|_| {
                    claimed
                        .as_ref()
                        .is_some_and(|claimed| claimed.source_usable(&db, &meeting.id))
                });
                MeetingListItem {
                    meeting,
                    audio_duration_us,
                }
            })
            .collect())
    }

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

    pub fn meeting_audio_summary(&self, meeting: &str) -> Result<MeetingAudioSummary, String> {
        let plan = self.canonical_audio_plan(meeting)?;
        self.require_canonical_audio_available(meeting, &plan)?;
        let duration_us = plan.tracks[0].end_us;
        Ok(MeetingAudioSummary {
            schema_version: 1,
            duration_us,
            modes: vec![MeetingPlaybackMode::Mixed],
        })
    }

    pub fn prepare_meeting_interval_cancellable(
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
    #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
    pub(crate) fn prepare_meeting_audio(
        &self,
        request: &MeetingPlaybackRequest,
    ) -> Result<MeetingAudio, String> {
        self.prepare_meeting_audio_cancellable(
            request,
            &crate::storage::test_support::never_cancelled,
        )
    }

    pub fn prepare_meeting_audio_cancellable(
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
        const CHANGED: &str = "再生準備中に会議音声の参照が変わりました";
        if self.canonical_audio_plan(&request.meeting_id)? != plan {
            return Err(CHANGED.into());
        }
        match &request.start_reference {
            // 分割した発言の解決は解析版の全部を読むため、版の番号の比較で足りる。
            Some(MeetingPlaybackStartReference::DraftUtterance { request: draft }) => {
                self.check_draft_utterance_audio_unchanged(draft)?
            }
            _ => {
                if self.resolve_meeting_playback_start(request, track.end_us)? != before {
                    return Err(CHANGED.into());
                }
            }
        }
        MeetingAudio::with_rate(vec![audio], track.end_us, vec![], 16000)
    }
}
