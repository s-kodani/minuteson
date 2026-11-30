use super::{now_ms, ExecutionProgress, JobKind, JobSnapshot, JobSpec, MAX_CHECKPOINT_BYTES};
use crate::current_formats::{
    continuous_transcription, ContinuousMode, CONTINUOUS_TRANSCRIPTION, WHISPER_WHOLE_MODE,
};
use crate::transcription::whisper_whole_job;
use rusqlite::{params, Connection, OptionalExtension, Row, Statement, Transaction};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;

/// 永続行は呼び出し側の接続で操作し、表示進捗だけをプロセス内に保持する。
#[derive(Default)]
pub(in crate::storage) struct JobStore {
    execution_progress: Mutex<HashMap<String, ExecutionProgress>>,
}

pub(super) enum RetryEnqueue {
    Existing(JobSnapshot),
    New(JobSnapshot),
}

impl JobStore {
    pub(super) fn save_job_checkpoint(
        transaction: &Transaction<'_>,
        job_id: &str,
        expected_completed_units: i64,
        completed_units: i64,
        checkpoint_json: &str,
    ) -> Result<JobSnapshot, String> {
        let current: Option<(String, i64, Option<i64>, bool)> = transaction
            .query_row(
                "SELECT state, completed_units, total_units, kind='transcription' AND json_extract(parameters_json,'$.schemaVersion') IS ?2 AND json_extract(parameters_json,'$.mode') IS ?3 FROM processing_jobs WHERE id = ?1",
                params![job_id, CONTINUOUS_TRANSCRIPTION, WHISPER_WHOLE_MODE],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let (state, current_units, total_units, whisper_whole) =
            current.ok_or("処理が見つかりません")?;
        if !matches!(state.as_str(), "running" | "pausing")
            || current_units != expected_completed_units
        {
            return Err("処理状態または再開位置が変わりました".into());
        }
        if total_units.is_some_and(|total| completed_units > total) {
            return Err("再開位置が総単位数を超えています".into());
        }
        if whisper_whole {
            let checkpoint = serde_json::from_str(checkpoint_json).map_err(|e| e.to_string())?;
            whisper_whole_job::validate_restart(completed_units, Some(&checkpoint))?;
        }
        let sequence: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) + 1 FROM job_checkpoints WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        let spec_hash: String = transaction
            .query_row(
                "SELECT spec_hash FROM processing_jobs WHERE id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        let checkpoint_hash = checkpoint_hash(&spec_hash, completed_units, checkpoint_json);
        let now = now_ms()?;
        transaction.execute(
            "INSERT INTO job_checkpoints (id, job_id, sequence, completed_units, checkpoint_json, checkpoint_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![Uuid::new_v4().to_string(), job_id, sequence, completed_units, checkpoint_json, checkpoint_hash, now],
        ).map_err(|error| error.to_string())?;
        let next_state = if state == "pausing" {
            "paused"
        } else {
            "running"
        };
        transaction.execute(
            "UPDATE processing_jobs SET state = ?1, completed_units = ?2, updated_at = ?3 WHERE id = ?4 AND state = ?5 AND completed_units = ?6",
            params![next_state, completed_units, now, job_id, state, current_units],
        ).map_err(|error| error.to_string())?;
        load_job(transaction, job_id)?.ok_or("処理を読み込めません".into())
    }

    pub(super) fn resume_job(
        transaction: &Transaction<'_>,
        job_id: &str,
    ) -> Result<JobSnapshot, String> {
        let current: Option<(String, String, Option<String>, String)> = transaction.query_row(
            "SELECT state, meeting_id, input_analysis_id, input_hash FROM processing_jobs WHERE id = ?1",
            params![job_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).optional().map_err(|error| error.to_string())?;
        let (state, meeting_id, analysis_id, input_hash) = current.ok_or("処理が見つかりません")?;
        if super::super::meeting_access::reserved(transaction, &meeting_id)? {
            return Err("この会議は削除の確認・処理中です".into());
        }
        require_audio_source(
            transaction,
            &load_job(transaction, job_id)?
                .ok_or("処理を読み込めません")?
                .kind,
            &meeting_id,
        )?;
        if !matches!(state.as_str(), "paused" | "interrupted") {
            return Err("再開可能な処理状態ではありません".into());
        }
        let has_retry: bool = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE retry_of_job_id = ?1)",
                params![job_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if has_retry {
            return Err("再試行先があるため元ジョブは再開できません".into());
        }
        validate_job_input(
            transaction,
            &meeting_id,
            analysis_id.as_deref(),
            &input_hash,
        )?;
        verify_latest_checkpoint(transaction, job_id)?;
        transaction.execute(
            "UPDATE processing_jobs SET state = 'queued', pause_reason = NULL, updated_at = ?1 WHERE id = ?2 AND state = ?3",
            params![now_ms()?, job_id, state],
        ).map_err(|error| error.to_string())?;
        load_job(transaction, job_id)?.ok_or("処理を読み込めません".into())
    }

    pub(super) fn finish_job(
        transaction: &Transaction<'_>,
        job_id: &str,
        expected_completed_units: i64,
        outcome: &str,
        error_code: Option<&str>,
    ) -> Result<JobSnapshot, String> {
        let current: Option<(String, i64)> = transaction
            .query_row(
                "SELECT state, completed_units FROM processing_jobs WHERE id = ?1",
                params![job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let (state, completed_units) = current.ok_or("処理が見つかりません")?;
        if completed_units != expected_completed_units {
            return Err("処理の再開位置が変わりました".into());
        }
        let permitted = match outcome {
            "failed" => matches!(
                state.as_str(),
                "running" | "pausing" | "paused" | "interrupted"
            ),
            "cancelled" => matches!(state.as_str(), "queued" | "paused" | "interrupted"),
            _ => false,
        };
        if !permitted {
            return Err("現在の処理状態から終了できません".into());
        }
        verify_latest_checkpoint(transaction, job_id)?;
        let now = now_ms()?;
        let changed = transaction.execute(
            "UPDATE processing_jobs SET state = ?1, error_code = ?2, finished_at = ?3, updated_at = ?3 WHERE id = ?4 AND state = ?5 AND completed_units = ?6",
            params![outcome, error_code, now, job_id, state, completed_units],
        ).map_err(|error| error.to_string())?;
        if changed != 1 {
            return Err("処理の終了競合が発生しました".into());
        }
        load_job(transaction, job_id)?.ok_or("処理を読み込めません".into())
    }

    pub(super) fn get_job(
        &self,
        connection: &Connection,
        job_id: &str,
    ) -> Result<JobSnapshot, String> {
        let mut job = load_job(connection, job_id)?.ok_or("処理が見つかりません")?;
        self.decorate_execution_progress(&mut job);
        Ok(job)
    }

    pub(super) fn job_is_running(connection: &Connection, job_id: &str) -> Result<bool, String> {
        connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE id=?1 AND state='running')",
                [job_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())
    }

    pub(super) fn list_jobs(
        &self,
        connection: &Connection,
        meeting_id: &str,
    ) -> Result<Vec<JobSnapshot>, String> {
        // Retain retired jobs in storage, but exclude them before applying the
        // current history limit and decoding executable job kinds.
        let mut query = connection.prepare("SELECT id, meeting_id, kind, state, operation_id, input_hash, spec_hash, completed_units, total_units, error_code, created_at, updated_at, output_analysis_id, pause_reason, retry_of_job_id, attempt, kind='transcription' AND json_extract(parameters_json,'$.mode') IS 'whisperWholeInput' FROM processing_jobs WHERE meeting_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 100").map_err(|e| e.to_string())?;
        let rows = query
            .query_map(params![meeting_id], job_from_row)
            .map_err(|e| e.to_string())?;
        let mut jobs = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for job in &mut jobs {
            self.decorate_execution_progress(job);
        }
        Ok(jobs)
    }

    pub(super) fn fixed_job_initial_operation(
        tx: &Transaction<'_>,
        job_id: &str,
    ) -> Result<String, String> {
        let (fixed, _) = read_fixed_input(tx, job_id)?;
        let current = load_job(tx, job_id)?.ok_or("処理がありません")?;
        initial_operation(current, &fixed, |parent_id| {
            let parent = load_job(tx, parent_id)?.ok_or("再試行元がありません")?;
            let (spec, _) = read_fixed_input(tx, parent_id)?;
            Ok((parent, spec))
        })
    }

    pub(super) fn request_job_pause(
        connection: &Connection,
        job_id: &str,
        reason: &str,
    ) -> Result<JobSnapshot, String> {
        let job = load_job(connection, job_id)?.ok_or("処理が見つかりません")?;
        if matches!(job.state.as_str(), "paused" | "pausing") {
            if reason == "user" {
                connection.execute("UPDATE processing_jobs SET pause_reason = 'user', updated_at = ?1 WHERE id = ?2", params![now_ms()?, job_id]).map_err(|e| e.to_string())?;
            }
            return load_job(connection, job_id)?.ok_or_else(|| "処理が見つかりません".into());
        }
        if !matches!(job.state.as_str(), "queued" | "running") {
            return Err("一時停止可能な処理ではありません".into());
        }
        connection.execute("UPDATE processing_jobs SET state = ?1, pause_reason = ?2, updated_at = ?3 WHERE id = ?4", params![if job.state == "queued" {"paused"} else {"pausing"}, reason, now_ms()?, job_id]).map_err(|e| e.to_string())?;
        load_job(connection, job_id)?.ok_or_else(|| "処理が見つかりません".into())
    }

    pub(super) fn validate_execution_progress(value: &ExecutionProgress) -> Result<(), String> {
        if value.total == 0
            || value.completed > value.total
            || (value.completed == value.total && value.phase != "reazon_continuous")
            || value.phase_completed > value.phase_total
        {
            return Err("話者補完の表示進捗が不正です".into());
        }
        Ok(())
    }

    pub(super) fn set_completion_progress(
        &self,
        id: &str,
        mut job: JobSnapshot,
        value: ExecutionProgress,
    ) -> Result<JobSnapshot, String> {
        if !supports_execution_progress(job.kind) || job.state != "running" {
            return Ok(job);
        }
        let mut map = self
            .execution_progress
            .lock()
            .map_err(|_| "進捗ロックを取得できません")?;
        if map
            .get(id)
            .is_some_and(|old| old.total != value.total || old.completed > value.completed)
        {
            return Err("話者補完の表示進捗が逆戻りしました".into());
        }
        map.insert(id.into(), value.clone());
        job.execution_progress = Some(value);
        Ok(job)
    }

    pub(super) fn clear_completion_progress(&self, id: &str) {
        if let Ok(mut map) = self.execution_progress.lock() {
            map.remove(id);
        }
    }

    pub(super) fn decorate_execution_progress(&self, job: &mut JobSnapshot) {
        if supports_execution_progress(job.kind) && job.state == "running" {
            job.execution_progress = self
                .execution_progress
                .lock()
                .ok()
                .and_then(|map| map.get(&job.id).cloned());
        }
    }

    pub(super) fn enqueue_retry_job(
        transaction: &Transaction<'_>,
        source: &JobSnapshot,
        verified_spec: &JobSpec,
        verified_checkpoint: Option<&Value>,
        operation_id: &str,
    ) -> Result<RetryEnqueue, String> {
        let original = load_job(transaction, &source.id)?.ok_or("元の処理が見つかりません")?;
        let (mut spec, checkpoint) = read_fixed_input(transaction, &source.id)?;
        require_audio_source(transaction, spec.kind.as_str(), &spec.meeting_id)?;
        if &original != source
            || &spec != verified_spec
            || checkpoint.as_ref() != verified_checkpoint
        {
            return Err("検証後に元ジョブまたは再開情報が変化しています".into());
        }
        if !retry_source_permitted(&original) || original.attempt >= 1000 {
            return Err(
                "失敗・取消済みの処理だけ再試行できます。一時停止・中断には再開を使ってください"
                    .into(),
            );
        }
        let attempt = original
            .attempt
            .checked_add(1)
            .ok_or("再試行番号が範囲外です")?;
        spec.operation_id = operation_id.into();
        let hash = retry_spec_hash(&spec, &original.id, attempt)?;
        if let Some(existing) = transaction
            .query_row(
                "SELECT id FROM processing_jobs WHERE operation_id = ?1",
                params![operation_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
        {
            let existing = load_job(transaction, &existing)?.ok_or("再試行が見つかりません")?;
            read_fixed_input(transaction, &existing.id)?;
            if existing.spec_hash != hash
                || existing.retry_of_job_id.as_deref() != Some(&original.id)
                || existing.attempt != attempt
            {
                return Err("同じ操作IDで別の再試行が指定されました".into());
            }
            return Ok(RetryEnqueue::Existing(existing));
        }
        let unfinished: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE retry_of_job_id = ?1 AND state IN ('queued', 'running', 'pausing', 'paused', 'interrupted'))", params![original.id], |row| row.get(0)).map_err(|e| e.to_string())?;
        if unfinished {
            return Err(
                "このジョブの再試行が既に存在します。再試行先の状態を確認してください".into(),
            );
        }
        validate_job_input(
            transaction,
            &spec.meeting_id,
            spec.input_analysis_id.as_deref(),
            &spec.input_hash,
        )?;
        let id = Uuid::new_v4().to_string();
        let now = now_ms()?;
        let profile = serde_json::to_string(&spec.profile_snapshot).map_err(|e| e.to_string())?;
        let parameters = serde_json::to_string(&spec.parameters).map_err(|e| e.to_string())?;
        if profile.len() > 65_536 || parameters.len() > MAX_CHECKPOINT_BYTES {
            return Err("再試行の固定条件が保存サイズ上限を超えています".into());
        }
        transaction.execute("INSERT INTO processing_jobs (id, meeting_id, kind, state, operation_id, retry_of_job_id, attempt, input_analysis_id, input_hash, profile_snapshot_json, parameters_json, spec_hash, total_units, created_at, updated_at) VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)", params![id, spec.meeting_id, spec.kind.as_str(), operation_id, original.id, attempt, spec.input_analysis_id, spec.input_hash, profile, parameters, hash, spec.total_units, now]).map_err(|e| e.to_string())?;
        // 全体入力の休止印に引き継ぐ途中結果はない。再試行先は空の状態で作る。
        if let Some(checkpoint) = checkpoint.filter(|_| !is_whisper_whole(&spec)) {
            let json = serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?;
            transaction.execute("INSERT INTO job_checkpoints (id, job_id, sequence, completed_units, checkpoint_json, checkpoint_hash, created_at) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6)", params![Uuid::new_v4().to_string(), id, original.completed_units, json, checkpoint_hash(&hash, original.completed_units, &json), now]).map_err(|e| e.to_string())?;
            transaction
                .execute(
                    "UPDATE processing_jobs SET completed_units = ?1 WHERE id = ?2",
                    params![original.completed_units, id],
                )
                .map_err(|e| e.to_string())?;
        }
        let next = load_job(transaction, &id)?.ok_or("再試行を読み込めません")?;
        verify_latest_checkpoint(transaction, &id)?;
        Ok(RetryEnqueue::New(next))
    }

    pub(super) fn recording_paused_ids(connection: &Connection) -> Result<Vec<String>, String> {
        let mut statement = connection.prepare("SELECT id FROM processing_jobs WHERE state = 'paused' AND pause_reason = 'recording' ORDER BY created_at, rowid").map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub(super) fn meeting_for_job(db: &Connection, id: &str) -> Result<String, String> {
        db.query_row(
            "SELECT meeting_id FROM processing_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    }

    pub(super) fn pause_running_for_recording(
        db: &Connection,
        unreserved: &str,
        audio: &str,
    ) -> Result<bool, String> {
        let changed = db.execute(
            &format!("UPDATE processing_jobs SET state='pausing',pause_reason='recording',updated_at=?1 WHERE state='running'{unreserved}{audio}"),
            params![now_ms()?],
        ).map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub(super) fn has_unstopped_jobs(db: &Connection) -> Result<bool, String> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE state IN ('running','pausing'))",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    }

    pub(super) fn pause_running_for_exit(
        db: &Connection,
        unreserved: &str,
        audio: &str,
    ) -> Result<(), String> {
        db.execute(&format!("UPDATE processing_jobs SET state='pausing',pause_reason='exit',updated_at=?1 WHERE state='running'{unreserved}{audio}"),params![now_ms()?]).map_err(|e|e.to_string())?;
        Ok(())
    }

    pub(super) fn queued_job_candidates<'a>(
        transaction: &'a Transaction<'_>,
        unreserved: &str,
        audio_jobs: &str,
    ) -> Result<Statement<'a>, String> {
        let executable = JobKind::ALL
            .iter()
            .map(|kind| format!("'{}'", kind.as_str()))
            .collect::<Vec<_>>()
            .join(",");
        transaction.prepare(&format!("SELECT id, meeting_id, input_analysis_id, input_hash,kind FROM processing_jobs WHERE state='queued' AND kind IN ({executable}) AND (?1 IS NULL OR kind=?1){unreserved}{audio_jobs} ORDER BY created_at,rowid LIMIT 4097")).map_err(|e|e.to_string())
    }

    pub(super) fn start_queued_job(
        transaction: &Transaction<'_>,
        id: &str,
    ) -> Result<JobSnapshot, String> {
        let now = now_ms()?;
        transaction.execute(
            "UPDATE processing_jobs SET state = 'running', started_at = COALESCE(started_at, ?1), updated_at = ?1 WHERE id = ?2 AND state = 'queued'",
            params![now, id],
        ).map_err(|error| error.to_string())?;
        load_job(transaction, id)?.ok_or("処理を読み込めません".into())
    }

    pub(in crate::storage) fn record_voice_match_progress(
        &self,
        id: &str,
        value: impl FnOnce() -> ExecutionProgress,
    ) {
        if let Ok(mut map) = self.execution_progress.lock() {
            map.insert(id.into(), value());
        }
    }

    #[cfg(test)]
    pub(in crate::storage) fn execution_progress_is_empty(&self) -> bool {
        self.execution_progress.lock().unwrap().is_empty()
    }
}

fn supports_execution_progress(kind: JobKind) -> bool {
    matches!(
        kind,
        JobKind::SpeakerCompletion
            | JobKind::VoiceMatching
            | JobKind::VoiceRegistration
            | JobKind::Transcription
            | JobKind::Diarization
    )
}

fn decode_enum_value<T: serde::de::DeserializeOwned>(
    column: usize,
    value: String,
) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(value)).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn decode_enum<T: serde::de::DeserializeOwned>(
    row: &Row<'_>,
    column: usize,
) -> rusqlite::Result<T> {
    decode_enum_value(column, row.get(column)?)
}

pub(super) fn job_from_row(row: &Row<'_>) -> rusqlite::Result<JobSnapshot> {
    Ok(JobSnapshot {
        execution_progress: None,
        id: row.get(0)?,
        meeting_id: row.get(1)?,
        kind: decode_enum(row, 2)?,
        state: decode_enum(row, 3)?,
        operation_id: row.get(4)?,
        input_hash: row.get(5)?,
        spec_hash: row.get(6)?,
        completed_units: row.get(7)?,
        total_units: row.get(8)?,
        error_code: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        output_analysis_id: row.get(12)?,
        pause_reason: row
            .get::<_, Option<String>>(13)?
            .map(|s| decode_enum_value(13, s))
            .transpose()?,
        retry_of_job_id: row.get(14)?,
        attempt: row.get(15)?,
        whisper_whole_input: row.get(16)?,
    })
}

pub(super) fn require_audio_source(
    db: &Connection,
    kind: &str,
    meeting: &str,
) -> Result<(), String> {
    #[cfg(any(unix, windows))]
    if kind.parse::<JobKind>().is_ok_and(JobKind::needs_audio) {
        super::super::deletion::audio::require_source(db, meeting)?;
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (db, kind, meeting);
    Ok(())
}

pub(in crate::storage) fn audio_job_kinds() -> String {
    JobKind::ALL
        .iter()
        .filter(|kind| kind.needs_audio())
        .map(|kind| format!("'{}'", kind.as_str()))
        .collect::<Vec<_>>()
        .join(",")
}

pub(in crate::storage) fn unreserved_audio_job_sql(
    db: &Connection,
    table: &str,
) -> Result<String, String> {
    let audio_kinds = audio_job_kinds();
    let column = format!("{table}.meeting_id");
    let unreserved = super::super::deletion::fence::audio_unreserved(db, &column)?;
    Ok(format!(
        " AND ({table}.kind NOT IN ({audio_kinds}) OR {unreserved})"
    ))
}

pub(in crate::storage) fn enqueue_in_transaction(
    transaction: &rusqlite::Transaction<'_>,
    spec: &JobSpec,
) -> Result<JobSnapshot, String> {
    if super::super::meeting_access::reserved(transaction, &spec.meeting_id)? {
        return Err("この会議は削除の確認・処理中です".into());
    }
    crate::current_formats::job(spec.kind.as_str(), &spec.parameters)?;
    if is_whisper_whole(spec) {
        whisper_whole_job::validate_spec(spec)?;
    }
    require_audio_source(transaction, spec.kind.as_str(), &spec.meeting_id)?;
    if spec.operation_id.trim().is_empty() || spec.operation_id.len() > 128 {
        return Err("処理の操作IDが不正です".into());
    }
    if !valid_hash(&spec.input_hash) || spec.total_units.is_some_and(|total| total < 0) {
        return Err("処理の入力ハッシュまたは総単位数が不正です".into());
    }
    if !spec.profile_snapshot.is_object() || !spec.parameters.is_object() {
        return Err("処理設定はJSONオブジェクトが必要です".into());
    }
    if spec.kind.needs_analysis() != spec.input_analysis_id.is_some() {
        return Err("処理種別と入力解析版が一致しません".into());
    }
    let profile_json =
        serde_json::to_string(&spec.profile_snapshot).map_err(|error| error.to_string())?;
    let parameters_json =
        serde_json::to_string(&spec.parameters).map_err(|error| error.to_string())?;
    if profile_json.len() > 65_536 || parameters_json.len() > MAX_CHECKPOINT_BYTES {
        return Err("処理設定が大きすぎます".into());
    }
    let spec_hash = fixed_spec_hash(spec, None, 1)?;
    if let Some(existing) = transaction.query_row(
            "SELECT id, meeting_id, kind, state, operation_id, input_hash, spec_hash, completed_units, total_units, error_code, created_at, updated_at, output_analysis_id, pause_reason, retry_of_job_id, attempt, kind='transcription' AND json_extract(parameters_json,'$.mode') IS 'whisperWholeInput' FROM processing_jobs WHERE operation_id = ?1",
            params![spec.operation_id],
            job_from_row,
        ).optional().map_err(|error| error.to_string())? {
            if existing.spec_hash != spec_hash {
                return Err("同じ操作IDで異なる処理条件が指定されました".into());
            }
            return Ok(existing);
        }
    super::super::model_profiles::jobs::gate(transaction, spec)?;
    let meeting_exists: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM meetings WHERE id = ?1)",
            params![spec.meeting_id],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if !meeting_exists {
        return Err("会議が見つかりません".into());
    }
    validate_job_input(
        &transaction,
        &spec.meeting_id,
        spec.input_analysis_id.as_deref(),
        &spec.input_hash,
    )?;
    let id = Uuid::new_v4().to_string();
    let now = now_ms()?;
    transaction.execute(
            "INSERT INTO processing_jobs (id, meeting_id, kind, state, operation_id, input_analysis_id, input_hash, profile_snapshot_json, parameters_json, spec_hash, total_units, created_at, updated_at) VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![id, spec.meeting_id, spec.kind.as_str(), spec.operation_id, spec.input_analysis_id, spec.input_hash, profile_json, parameters_json, spec_hash, spec.total_units, now],
        ).map_err(|error| error.to_string())?;
    let snapshot = load_job(&transaction, &id)?.ok_or("処理を読み込めません")?;
    Ok(snapshot)
}

// Shared lineage policy. The caller supplies its validated spec reader: live
// jobs verify native hashes; portable sources retain original identity hashes.
pub(in crate::storage) fn initial_operation(
    mut current: JobSnapshot,
    fixed: &JobSpec,
    mut read: impl FnMut(&str) -> Result<(JobSnapshot, JobSpec), String>,
) -> Result<String, String> {
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(current.id.clone()) || seen.len() > 1000 {
            return Err("再試行の由来が循環しているか長すぎます".into());
        }
        let Some(parent_id) = current.retry_of_job_id.as_deref() else {
            if current.attempt != 1 {
                return Err("元の試行番号が不正です".into());
            }
            return Ok(current.operation_id);
        };
        let (parent, spec) = read(parent_id)?;
        if parent.id != parent_id
            || parent.meeting_id != fixed.meeting_id
            || parent.attempt.checked_add(1) != Some(current.attempt)
            || !retry_source_permitted(&parent)
            || spec.meeting_id != fixed.meeting_id
            || spec.kind != fixed.kind
            || spec.input_analysis_id != fixed.input_analysis_id
            || spec.input_hash != fixed.input_hash
            || spec.profile_snapshot != fixed.profile_snapshot
            || spec.parameters != fixed.parameters
            || spec.total_units != fixed.total_units
        {
            return Err("再試行の固定条件または由来が一致しません".into());
        }
        current = parent;
    }
}

fn retry_source_permitted(source: &JobSnapshot) -> bool {
    matches!(source.state.as_str(), "failed" | "cancelled")
}

pub(in crate::storage) fn load_job(
    connection: &Connection,
    id: &str,
) -> Result<Option<JobSnapshot>, String> {
    connection.query_row(
        "SELECT id, meeting_id, kind, state, operation_id, input_hash, spec_hash, completed_units, total_units, error_code, created_at, updated_at, output_analysis_id, pause_reason, retry_of_job_id, attempt, kind='transcription' AND json_extract(parameters_json,'$.mode') IS 'whisperWholeInput' FROM processing_jobs WHERE id = ?1",
        params![id], job_from_row,
    ).optional().map_err(|error| error.to_string())
}

pub(in crate::storage) fn read_fixed_input(
    connection: &Connection,
    job_id: &str,
) -> Result<(JobSpec, Option<Value>), String> {
    let spec: JobSpec = connection.query_row("SELECT meeting_id, kind, operation_id, input_analysis_id, input_hash, profile_snapshot_json, parameters_json, total_units FROM processing_jobs WHERE id = ?1", params![job_id], |row| {
        let kind: String = row.get(1)?;
        let profile: String = row.get(5)?;
        let parameters: String = row.get(6)?;
        let decode = |index, error| rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(error));
        Ok(JobSpec { meeting_id: row.get(0)?, kind: serde_json::from_value(Value::String(kind)).map_err(|e| decode(1, e))?, operation_id: row.get(2)?, input_analysis_id: row.get(3)?, input_hash: row.get(4)?, profile_snapshot: serde_json::from_str(&profile).map_err(|e| decode(5, e))?, parameters: serde_json::from_str(&parameters).map_err(|e| decode(6, e))?, total_units: row.get(7)? })
    }).map_err(|e| e.to_string())?;
    crate::current_formats::job(spec.kind.as_str(), &spec.parameters)?;
    let job = load_job(connection, job_id)?.ok_or("処理が見つかりません")?;
    let hash = fixed_spec_hash(&spec, job.retry_of_job_id.as_deref(), job.attempt)?;
    if hash != job.spec_hash {
        return Err("処理の固定設定または再試行情報が変更されています".into());
    }
    verify_latest_checkpoint(connection, job_id)?;
    let checkpoint: Option<String> = connection.query_row("SELECT checkpoint_json FROM job_checkpoints WHERE job_id = ?1 ORDER BY sequence DESC LIMIT 1", params![job_id], |row| row.get(0)).optional().map_err(|e| e.to_string())?;
    Ok((
        spec,
        checkpoint
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(|e| e.to_string())?,
    ))
}

fn is_whisper_whole(spec: &JobSpec) -> bool {
    spec.kind == JobKind::Transcription
        && continuous_transcription(&spec.parameters) == Some(ContinuousMode::WhisperWholeInput)
}

fn retry_spec_hash(spec: &JobSpec, source: &str, attempt: i64) -> Result<String, String> {
    fixed_spec_hash(spec, Some(source), attempt)
}

fn fixed_spec_hash(spec: &JobSpec, source: Option<&str>, attempt: i64) -> Result<String, String> {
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

pub(super) fn validate_job_input(
    connection: &Connection,
    meeting_id: &str,
    analysis_id: Option<&str>,
    input_hash: &str,
) -> Result<(), String> {
    if let Some(analysis_id) = analysis_id {
        let fixed: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM analysis_revisions WHERE id = ?1 AND meeting_id = ?2 AND publication_state IN ('committed', 'internal_snapshot') AND content_hash = ?3)",
            params![analysis_id, meeting_id, input_hash], |row| row.get(0),
        ).map_err(|error| error.to_string())?;
        if !fixed {
            return Err("処理の入力解析版が変更されています".into());
        }
    }
    Ok(())
}

pub(in crate::storage) fn verify_latest_checkpoint(
    connection: &Connection,
    job_id: &str,
) -> Result<(), String> {
    let job: (String, i64, bool) = connection
        .query_row(
            "SELECT spec_hash, completed_units, kind='transcription' AND json_extract(parameters_json,'$.schemaVersion') IS ?2 AND json_extract(parameters_json,'$.mode') IS ?3 FROM processing_jobs WHERE id = ?1",
            params![job_id, CONTINUOUS_TRANSCRIPTION, WHISPER_WHOLE_MODE],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| error.to_string())?;
    let latest: Option<(i64, String, String)> = connection.query_row(
        "SELECT completed_units, checkpoint_json, checkpoint_hash FROM job_checkpoints WHERE job_id = ?1 ORDER BY sequence DESC LIMIT 1",
        params![job_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(|error| error.to_string())?;
    match latest {
        Some((units, json, hash))
            if units == job.1 && checkpoint_hash(&job.0, units, &json) == hash =>
        {
            if job.2 {
                let checkpoint = serde_json::from_str(&json).map_err(|e| e.to_string())?;
                whisper_whole_job::validate_restart(units, Some(&checkpoint))?;
            }
            Ok(())
        }
        None if job.1 == 0 => Ok(()),
        _ => Err("処理の再開情報が変更されています".into()),
    }
}

pub(in crate::storage) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub(in crate::storage) fn hash_bytes(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes);
    mon_core::hash::sha256_output_hex(hasher.finalize())
}

pub(in crate::storage) fn checkpoint_hash(spec_hash: &str, units: i64, json: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mon-job-checkpoint-v1");
    hasher.update(spec_hash.as_bytes());
    hasher.update(units.to_be_bytes());
    hasher.update(json.as_bytes());
    mon_core::hash::sha256_output_hex(hasher.finalize())
}
