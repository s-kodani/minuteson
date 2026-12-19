use super::follow_up::{diarization_link, follow_up_state, Link};
use super::*;

/// 一つの読取トランザクションで固定入力と公開済みの成果物を照合する。
pub(super) struct NotificationCheck<'a> {
    transaction: &'a rusqlite::Transaction<'a>,
    job: JobSnapshot,
    spec: JobSpec,
    checkpoint: Option<Value>,
}

impl<'a> NotificationCheck<'a> {
    pub(super) fn new(
        transaction: &'a rusqlite::Transaction<'a>,
        job: JobSnapshot,
        spec: JobSpec,
        checkpoint: Option<Value>,
    ) -> Self {
        Self {
            transaction,
            job,
            spec,
            checkpoint,
        }
    }

    pub(super) fn verify(self) -> Result<NotificationOutput, String> {
        match self.job.kind {
            JobKind::Transcription | JobKind::Diarization => self.analysis(),
            JobKind::MinutesGeneration => self.minutes(),
            JobKind::VoiceRegistration | JobKind::VoiceMatching => self.voice(),
            JobKind::SpeakerCompletion => self.completion(),
        }
    }

    fn completion(self) -> Result<NotificationOutput, String> {
        let Self {
            transaction,
            job,
            checkpoint,
            ..
        } = self;
        let details = mon_core::job::notification::speaker_completion::notification_summary(
            &job,
            checkpoint.as_ref(),
            |job, id| {
                super::super::speaker_completion::verify_notification_output(transaction, job, id)
            },
        )?;
        Ok(NotificationOutput {
            content_hash: job.spec_hash.clone(),
            job,
            publication_state: "completion".into(),
            warnings: details,
            follow_up: None,
        })
    }

    fn voice(self) -> Result<NotificationOutput, String> {
        let Self {
            job, checkpoint, ..
        } = self;
        mon_core::job::notification::voice::validate_notification(&job, checkpoint.as_ref())?;
        Ok(NotificationOutput {
            content_hash: job.spec_hash.clone(),
            job,
            publication_state: "voice".into(),
            warnings: vec![],
            follow_up: None,
        })
    }

    fn minutes(self) -> Result<NotificationOutput, String> {
        let Self {
            transaction,
            job,
            spec,
            checkpoint,
        } = self;
        if !mon_core::job::is_markdown(&spec) {
            return Err("旧形式の議事録生成結果には対応していません".into());
        }
        verify_latest_checkpoint(transaction, &job.id)?;
        if job.output_analysis_id.is_some()
            || job.total_units != Some(job.completed_units)
            || job.completed_units < 1
        {
            return Err("議事録Markdownの完了状態が不正です".into());
        }
        let hash = checkpoint
            .as_ref()
            .and_then(|c| c["markdownHash"].as_str())
            .filter(|h| valid_hash(h))
            .ok_or("議事録の生成結果ハッシュがありません")?
            .to_string();
        let target: crate::storage::minutes_markdown::GenerationTarget =
            serde_json::from_value(spec.parameters["generation"]["markdownTarget"].clone())
                .map_err(|e| e.to_string())?;
        let base = target.expected.as_ref().map_or(0, |s| s.lock_version);
        if target.schema_version != 1
            || base < 0
            || target
                .expected
                .as_ref()
                .is_some_and(|s| s.lock_version < 1 || !valid_hash(&s.content_hash))
        {
            return Err("議事録の固定保存条件が不正です".into());
        }
        let saved_lock = base.checked_add(1).ok_or("議事録の保存状態が不正です")?;
        let current = crate::storage::minutes_markdown::read(transaction, &job.meeting_id)?
            .ok_or("保存した議事録がありません")?;
        if current.lock_version < saved_lock
            || current.operation_id != job.operation_id && current.lock_version == saved_lock
            || current.operation_id == job.operation_id
                && (current.lock_version != saved_lock || current.content_hash != hash)
        {
            return Err("議事録の保存結果が一致しません。成功通知を保留します".into());
        }
        let publication_state = if current.operation_id == job.operation_id {
            "markdown"
        } else {
            "superseded"
        }
        .to_string();
        Ok(NotificationOutput {
            job,
            content_hash: hash,
            publication_state,
            warnings: vec![],
            follow_up: None,
        })
    }

    fn analysis(self) -> Result<NotificationOutput, String> {
        let Self {
            transaction, job, ..
        } = self;
        let id = job
            .output_analysis_id
            .as_deref()
            .ok_or("保存結果の解析版がありません")?;
        let computed = crate::storage::revisions::analysis_content_hash(transaction, id)?;
        let (content_hash, publication_state): (String, String) = transaction
            .query_row(
                "SELECT content_hash, publication_state FROM analysis_revisions WHERE id=?1 AND meeting_id=?2 AND publication_state IN ('candidate','committed')",
                params![id, job.meeting_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or("ジョブと保存結果の会議または公開状態が一致しません")?;
        if !valid_hash(&content_hash) || content_hash != computed {
            return Err("保存結果の内容が変更されています。成功通知を保留します".into());
        }
        let count: i64 = transaction.query_row(
            "SELECT coalesce(json_array_length(json_extract(config_json,'$.reviewRanges')),0) FROM analysis_revisions WHERE id=?1",
            params![id],
            |row| row.get(0),
        ).map_err(|e| e.to_string())?;
        let warnings = if count > 0 {
            vec![format!(
                "認識できない区間が{count}件あります。会議を開いて音声を確認してください。"
            )]
        } else {
            vec![]
        };
        let mut warnings = warnings;
        let follow_up = if job.kind == JobKind::Diarization {
            let (state, details) = follow_up(transaction, &job)?;
            warnings.extend(details);
            Some(state.to_owned())
        } else {
            None
        };
        Ok(NotificationOutput {
            job,
            content_hash,
            publication_state,
            warnings,
            follow_up,
        })
    }
}

/// 話者分離の完了を、反映後に続く自動の声の照合・話者補完の終わりまで待つための状態。
/// 後続が終わった時点で、補完の要確認の内容も返す。
fn follow_up(
    transaction: &rusqlite::Transaction<'_>,
    job: &JobSnapshot,
) -> Result<(&'static str, Vec<String>), String> {
    let intent = match diarization_link(transaction, job)? {
        Link::NotPublished => return Ok(("pending", vec![])),
        Link::Stopped => return Ok(("failed", vec![])),
        Link::None => return Ok(("completed", vec![])),
        Link::Intent(intent) => intent,
    };
    let state = follow_up_state(&intent.phase)?;
    if state != "completed" {
        return Ok((state, vec![]));
    }
    let Some(completion) = intent.completion_job_id.as_deref() else {
        return Ok((state, vec![]));
    };
    let saved = load_job(transaction, completion)?.ok_or("話者補完のジョブがありません")?;
    if saved.state != "succeeded" {
        return Ok((state, vec![]));
    }
    let (_, checkpoint) = read_fixed_input(transaction, completion)?;
    let details = mon_core::job::notification::speaker_completion::notification_summary(
        &saved,
        checkpoint.as_ref(),
        |job, id| {
            super::super::speaker_completion::verify_notification_output(transaction, job, id)
        },
    )?;
    // 補完の件数だけの報告は通知に出さない。低信頼で要確認の補完があるときだけ、内容を添える。
    let review = checkpoint
        .as_ref()
        .and_then(|c| c["needsReviewCount"].as_u64())
        .is_some_and(|n| n > 0);
    Ok((state, if review { details } else { vec![] }))
}
