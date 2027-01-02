//! 救出の後に保存した記録を読み返し、確認した内容と同じかをテストで確かめる。
use super::*;

impl Storage {
    /// Durable result, not new recovery authority. This remains readable after
    /// restart/restore or intentional audio deletion and says only what commit
    /// recorded, not whether the current bodies are still playable.
    pub(crate) fn partial_recovery_result(
        &self,
        session_id: &str,
        review_hash: &str,
    ) -> Result<Option<Summary>, String> {
        self.managed_anchor.verify()?;
        if !crate::input_levels::valid_owner(session_id) || !valid_result_hash(review_hash) {
            return Err("部分救出の結果照合条件が不正です".into());
        }
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        read_result(&db, session_id, review_hash)
    }
}

fn valid_result_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn read_result(
    db: &Connection,
    session_id: &str,
    expected_hash: &str,
) -> Result<Option<Summary>, String> {
    let Some(session) = load_session(db, session_id)? else {
        return Ok(None);
    };
    if !crate::input_levels::valid_owner(&session.meeting_id) {
        return Err("保存済み部分救出の会議IDが不正です".into());
    }
    let canonical_config: Option<(Option<String>,u32,u32,String,String)> = db.query_row(
        "SELECT CASE WHEN length(CAST(t.processing_config_json AS BLOB))<=4194304 THEN t.processing_config_json ELSE NULL END,t.sample_rate,t.channels,t.format,a.source_json FROM audio_tracks t JOIN meeting_audio_commits a ON a.track_id=t.id AND a.meeting_id=t.meeting_id WHERE t.session_id=?1 AND t.kind='processed'",
        [session_id], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    ).optional().map_err(|e|e.to_string())?;
    if let Some((text, rate, channels, format, source_json)) = canonical_config {
        let text = text.ok_or("保存済み部分救出の記録上限を超えています")?;
        let config: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let recovery = &config["partial_recovery"];
        if recovery.is_null() && session.state != "interrupted" {
            return Ok(None);
        }
        if session.state != "interrupted"
            || session.ended_at_utc_ms.is_some()
            || rate != 16000
            || channels != 1
            || format != "wav"
            || recovery["acquisitionEndKnown"] != false
            || !recovery["tailLossUs"].is_null()
        {
            return Err("部分救出の正式WAVの形式・取得終了記録が不正です".into());
        }
        let source: serde_json::Value =
            serde_json::from_str(&source_json).map_err(|error| error.to_string())?;
        if source["partialRecovery"] != *recovery {
            return Err("部分救出の正式WAVと確認記録が一致しません".into());
        }
        let hash = recovery["reviewHash"]
            .as_str()
            .filter(|v| valid_result_hash(v))
            .ok_or("部分救出の結果ハッシュが不正です")?;
        if expected_hash != hash {
            return Ok(None);
        }
        if crate::storage::meeting_audio::read_historical(db, &session.meeting_id)?.is_none() {
            return Err("部分救出の正式WAV記録がありません".into());
        }
        let summary = Summary {
            session_id: session.id,
            meeting_id: session.meeting_id,
            review_hash: hash.into(),
            duration_us: session.duration_us,
            lanes: serde_json::from_value(recovery["lanes"].clone()).map_err(|e| e.to_string())?,
            acquisition_end_known: false,
            tail_loss_us: None,
        };
        summary.validate()?;
        return Ok(Some(summary));
    }
    let mut query = db.prepare("SELECT kind,sample_rate,channels,CASE WHEN length(CAST(processing_config_json AS BLOB))<=4194304 THEN processing_config_json ELSE NULL END FROM audio_tracks WHERE session_id=?1 AND kind IN ('mic','system') ORDER BY kind LIMIT 3").map_err(|e|e.to_string())?;
    let tracks = query
        .query_map([session_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if tracks.is_empty() {
        return Ok(None);
    }
    if tracks.len() > 2 || tracks.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err("保存済み部分救出の入力数が不正です".into());
    }
    let configs = tracks
        .iter()
        .map(|t| {
            let text =
                t.3.as_deref()
                    .ok_or("保存済み部分救出の記録上限を超えています")?;
            serde_json::from_str::<serde_json::Value>(text).map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, String>>()?;
    let recovery = &configs[0]["partial_recovery"];
    let Some(hash) = recovery["reviewHash"]
        .as_str()
        .filter(|v| valid_result_hash(v))
    else {
        return Ok(None);
    };
    if expected_hash != hash {
        return Ok(None);
    }
    if !crate::storage::transcription::partial_recording_committed(db, &session.meeting_id)? {
        return Ok(None);
    }
    if configs
        .iter()
        .any(|value| &value["partial_recovery"] != recovery)
    {
        return Err("保存済み部分救出の入力ごとの記録が一致しません".into());
    }
    let lanes: Vec<LaneReview> =
        serde_json::from_value(recovery["lanes"].clone()).map_err(|e| e.to_string())?;
    let summary = Summary {
        session_id: session.id,
        meeting_id: session.meeting_id,
        review_hash: hash.into(),
        duration_us: session.duration_us,
        lanes,
        acquisition_end_known: false,
        tail_loss_us: None,
    };
    summary.validate()?;
    if summary
        .lanes
        .iter()
        .filter(|lane| lane.state == "available")
        .count()
        != tracks.len()
        || tracks.iter().any(|(kind, rate, channels, _)| {
            !summary.lanes.iter().any(|lane| {
                lane.state == "available"
                    && lane.lane
                        == if kind == "mic" {
                            "microphone"
                        } else {
                            "system"
                        }
                    && lane.sample_rate == Some(*rate)
                    && lane.channels == Some(*channels)
            })
        })
    {
        return Err("保存済み部分救出の入力・形式が登録と一致しません".into());
    }
    Ok(Some(summary))
}

impl Summary {
    fn validate(&self) -> Result<(), String> {
        if self.lanes.len() != 2
            || self.lanes[0].lane != "microphone"
            || self.lanes[1].lane != "system"
            || self.acquisition_end_known
            || self.tail_loss_us.is_some()
            || self.duration_us < 0
        {
            return Err("部分救出の範囲・取得終了記録が不正です".into());
        }
        let mut earliest = None;
        let mut extent = 0;
        for lane in &self.lanes {
            if lane.state == "available" {
                let start = lane.start_us.ok_or("部分救出の始端がありません")?;
                let end = lane.end_us.ok_or("部分救出の終端がありません")?;
                if start < 0
                    || end <= start
                    || lane.sealed_segments == 0
                    || lane.sealed_segments > 32768
                    || lane.frames == 0
                    || lane.frames > 9_007_199_254_740_991
                    || !lane
                        .sample_rate
                        .is_some_and(|v| (8000..=384000).contains(&v))
                    || !lane.channels.is_some_and(|v| (1..=8).contains(&v))
                {
                    return Err("部分救出の測定範囲が不正です".into());
                }
                earliest = Some(earliest.map_or(start, |old: i64| old.min(start)));
                extent = extent.max(end);
            } else if !matches!(lane.state.as_str(), "empty" | "missing" | "unreadable")
                || lane.sealed_segments != 0
                || lane.frames != 0
                || lane.start_us.is_some()
                || lane.end_us.is_some()
                || lane.sample_rate.is_some()
                || lane.channels.is_some()
            {
                return Err("検証できない入力に測定範囲があります".into());
            }
        }
        if earliest.is_some_and(|start| start != 0)
            || extent != self.duration_us
            || self.duration_us > 9_007_199_254_740_991
        {
            return Err("部分救出の時間軸が不正です".into());
        }
        Ok(())
    }
}
