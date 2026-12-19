//! 話者分離の通知を、反映後に続く自動の声の照合・話者補完の終わりまで束ねるための読み取り。
//!
//! 通知はジョブごとの成功ではなく、一連の処理の終わりに1回だけ出す。ジョブそのものは分けたまま、
//! 話者分離のジョブと後続の意図（`post_analysis_intents`）を、解析工程（`analysis_flows`）を経由して結び付ける。
//! 反映した解析版の ID は、話者の統合で候補の解析版の ID と一致しない場合があるため、
//! ジョブの `output_analysis_id` とは直接比べない。
use super::*;

pub(super) struct Intent {
    pub id: String,
    pub phase: String,
    pub completion_job_id: Option<String>,
}

/// 話者分離のジョブと、その反映に対応する後続の意図との関係。
pub(super) enum Link {
    /// 話者分離の結果をまだ反映していない、または反映できずに止まっている。
    NotPublished,
    /// 工程が取り消し・失敗で止まり、結果を反映していない。
    Stopped,
    /// 後続の意図がない（古い解析、工程が別の実行へ移った、後続なし）。
    None,
    Intent(Intent),
}

/// 同じ会議の工程が指す話者分離のジョブについて、その反映で作られた意図を探す。
/// 工程は会議に1つで、新しい実行へ移ると別のジョブを指す。反映済みの間は、
/// 工程が指すジョブの意図がその会議で最も新しい意図になる。
pub(super) fn diarization_link(connection: &Connection, job: &JobSnapshot) -> Result<Link, String> {
    let stage: Option<String> = connection
        .query_row(
            "SELECT stage FROM analysis_flows WHERE meeting_id=?1 AND diarization_job_id=?2",
            params![job.meeting_id, job.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match stage.as_deref() {
        // 新しい実行へ移った、または工程の外で実行された話者分離。後続の意図はない。
        None => return Ok(Link::None),
        Some("review") => {}
        Some("attention") => return Ok(Link::Stopped),
        // 話者分離は終えたが、結果の反映（確認を含む）を待っている。
        Some(_) => return Ok(Link::NotPublished),
    }
    let intent = connection
        .query_row(
            "SELECT id,phase,completion_job_id FROM post_analysis_intents WHERE meeting_id=?1 AND created_at>=?2 ORDER BY created_at DESC,rowid DESC LIMIT 1",
            params![job.meeting_id, job.created_at],
            |row| {
                Ok(Intent {
                    id: row.get(0)?,
                    phase: row.get(1)?,
                    completion_job_id: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(intent.map_or(Link::None, Link::Intent))
}

/// 後続の意図の段階を、通知に使う3つの状態へ分ける。
pub(super) fn follow_up_state(phase: &str) -> Result<&'static str, String> {
    match phase {
        "completion_pending" | "completion_enqueued" | "matching_pending" | "matching_enqueued" => {
            Ok("pending")
        }
        "completed" | "restored" => Ok("completed"),
        "stale" | "blocked" => Ok("failed"),
        _ => Err("後続処理の状態を確認できません".into()),
    }
}

/// 自動の話者補完・声の照合のジョブが、どの話者分離のジョブに続くものかを返す。
/// 手動で実行した声の照合は、意図に結び付かないため `None`。
pub(super) fn follow_up_of(
    connection: &Connection,
    job: &JobSnapshot,
) -> Result<Option<String>, String> {
    if !matches!(
        job.kind,
        JobKind::SpeakerCompletion | JobKind::VoiceMatching
    ) {
        return Ok(None);
    }
    let intent: Option<String> = connection
        .query_row(
            "SELECT id FROM post_analysis_intents WHERE meeting_id=?1 AND (completion_job_id=?2 OR matching_job_id=?2)",
            params![job.meeting_id, job.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(intent) = intent else {
        return Ok(None);
    };
    let diarization: Option<String> = connection
        .query_row(
            "SELECT d.id FROM analysis_flows f JOIN processing_jobs d ON d.id=f.diarization_job_id AND d.meeting_id=f.meeting_id WHERE f.meeting_id=?1 AND d.kind='diarization'",
            params![job.meeting_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(diarization) = diarization else {
        return Ok(None);
    };
    let owner = load_job(connection, &diarization)?.ok_or("話者分離のジョブがありません")?;
    Ok(match diarization_link(connection, &owner)? {
        Link::Intent(found) if found.id == intent => Some(diarization),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::follow_up_state;

    #[test]
    fn every_intent_phase_maps_to_one_notification_state() {
        for phase in [
            "completion_pending",
            "completion_enqueued",
            "matching_pending",
            "matching_enqueued",
        ] {
            assert_eq!(follow_up_state(phase).unwrap(), "pending", "{phase}");
        }
        for phase in ["completed", "restored"] {
            assert_eq!(follow_up_state(phase).unwrap(), "completed", "{phase}");
        }
        for phase in ["stale", "blocked"] {
            assert_eq!(follow_up_state(phase).unwrap(), "failed", "{phase}");
        }
        assert!(follow_up_state("unknown").is_err());
    }
}
