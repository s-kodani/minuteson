// 公開範囲が pub(crate)・pub(in …) の関数が、同じモジュール階層の内側だけで使う、より狭い可視性の型を受け渡す。
// 型は呼び出し側の階層でしか構築できないため、可視性は広げずにこの警告だけ対象外にする。
#![allow(private_interfaces)]
use super::work_states::{executing_jobs, sql_list, unfinished_jobs, RECORDING_ACTIVE};
use super::*;
use rusqlite::TransactionBehavior;
use serde_json::Value;

mod cancellation;
mod follow_up;
mod notification_output;
mod store;

use notification_output::NotificationCheck;
pub(super) use store::JobStore;
pub(super) use store::{
    audio_job_kinds, enqueue_in_transaction, initial_operation, load_job, read_fixed_input,
    unreserved_audio_job_sql, verify_latest_checkpoint,
};
use store::{job_from_row, require_audio_source, validate_job_input, RetryEnqueue};

const MAX_CHECKPOINT_BYTES: usize = 1024 * 1024;

pub use cancellation::Cancellation;
pub(super) use mon_core::hash::is_sha256_hex as valid_hash;
#[cfg(test)]
pub use mon_core::job::JobState;
pub(super) use mon_core::job::{checkpoint_hash, hash_bytes};
pub use mon_core::job::{ExecutionProgress, JobKind, JobSnapshot, JobSpec};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationJob {
    #[serde(flatten)]
    pub job: JobSnapshot,
    pub meeting_title: String,
    pub analysis_operation: Option<AnalysisOperation>,
    /// 自動の話者補完・声の照合が続く、元の話者分離のジョブ。通知を話者分離へ束ねるために使う。
    pub follow_up_of: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnalysisOperation {
    pub id: String,
    pub started_at_ms: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationOutput {
    pub job: JobSnapshot,
    pub content_hash: String,
    pub publication_state: String,
    pub warnings: Vec<String>,
    /// 話者分離だけ。反映後の自動の声の照合・話者補完の状態（`pending`・`completed`・`failed`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<String>,
}

/// 処理の ID ごとに、その処理を含む解析工程を返す。再実行の元をたどるか、自動の後続処理の印で結び付ける。
/// 近い時刻や同じ会議というだけでは結び付けない。
fn analysis_operations(
    connection: &Connection,
    job_ids: &str,
) -> Result<std::collections::HashMap<String, AnalysisOperation>, String> {
    let mut query = connection
        .prepare(
            "WITH RECURSIVE targets(id) AS (SELECT value FROM json_each(?1)),
             parents(job,id,depth) AS (
               SELECT id,id,0 FROM targets
               UNION ALL
               SELECT p.job,j.retry_of_job_id,p.depth+1 FROM processing_jobs j JOIN parents p ON j.id=p.id WHERE j.retry_of_job_id IS NOT NULL AND p.depth<64)
             SELECT p.job,f.id,f.created_at FROM parents p
               JOIN processing_jobs j ON j.id=p.job
               JOIN analysis_flows f ON f.meeting_id=j.meeting_id AND (f.transcription_job_id=p.id OR f.diarization_job_id=p.id)
             UNION
             SELECT j.id,f.id,f.created_at FROM targets t
               JOIN processing_jobs j ON j.id=t.id
               JOIN analysis_flows f ON f.meeting_id=j.meeting_id
               JOIN processing_jobs d ON d.id=f.diarization_job_id
               WHERE json_extract(j.parameters_json,'$.automaticAnalysisProgress')=1 AND (j.input_analysis_id=d.output_analysis_id OR EXISTS(
                 SELECT 1 FROM analysis_revisions m WHERE m.id=j.input_analysis_id AND m.meeting_id=j.meeting_id AND json_extract(m.config_json,'$.jobId')=d.id) OR EXISTS(
                 SELECT 1 FROM analysis_revisions r JOIN processing_jobs c ON c.id=json_extract(r.config_json,'$.speakerCompletion.jobId')
                 WHERE r.id=j.input_analysis_id AND r.meeting_id=j.meeting_id AND c.meeting_id=j.meeting_id AND c.kind='speaker_completion' AND c.state='succeeded'
                 AND json_extract(c.parameters_json,'$.automaticAnalysisProgress')=1 AND c.input_analysis_id=d.output_analysis_id))",
        )
        .map_err(|e| e.to_string())?;
    let operations = query
        .query_map([job_ids], |row| {
            Ok((
                row.get(0)?,
                AnalysisOperation {
                    id: row.get(1)?,
                    started_at_ms: row.get(2)?,
                },
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok(operations)
}

impl Storage {
    // Read the exact output, not the UI's bounded candidate history. One
    // transaction binds the immutable job, meeting ownership and stored hash.
    pub fn notification_output(&self, job_id: &str) -> Result<NotificationOutput, String> {
        uuid::Uuid::parse_str(job_id).map_err(|_| "解析通知のジョブIDが不正です")?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|e| e.to_string())?;
        let job = load_job(&tx, job_id)?.ok_or("通知対象のジョブがありません")?;
        if job.state != "succeeded" {
            return Err("通知対象の処理は成功していません".into());
        }
        let (spec, checkpoint) = read_fixed_input(&tx, job_id)?;
        NotificationCheck::new(&tx, job, spec, checkpoint).verify()
    }

    pub fn resume_recording_jobs(&self) -> Result<(), String> {
        let ids = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            JobStore::recording_paused_ids(&connection)?
        };
        for id in ids {
            let skip = {
                let db = self
                    .connection
                    .lock()
                    .map_err(|_| "DBロックを取得できません")?;
                let meeting = JobStore::meeting_for_job(&db, &id)?;
                super::meeting_access::reserved(&db, &meeting)?
            };
            if skip {
                continue;
            }
            if let Err(error) = self.resume_job(&id) {
                mon_core::observation::report_error("analysis", &error);
            }
        }
        Ok(())
    }

    pub fn pause_for_exit(&self) -> Result<(), String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        if self.retired.load(std::sync::atomic::Ordering::Acquire) {
            let active = JobStore::has_unstopped_jobs(&db)?;
            if active {
                return Err("旧保存先に停止未完了の処理があります。書込停止を維持します".into());
            }
            return Ok(());
        }
        if self.data_write_blocked() {
            return Ok(());
        }
        let unreserved = super::meeting_access::unreserved_sql(&db, "meeting_id")?;
        let audio = unreserved_audio_job_sql(&db, "processing_jobs")?;
        JobStore::pause_running_for_exit(&db, &unreserved, &audio)
    }
    pub fn enqueue_job(&self, spec: JobSpec) -> Result<JobSnapshot, String> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let snapshot = enqueue_in_transaction(&transaction, &spec)?;
        transaction.commit().map_err(|e| e.to_string())?;
        mon_core::observation::job(&snapshot);
        Ok(snapshot)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn acquire_next_job(&self) -> Result<Option<JobSnapshot>, String> {
        self.acquire_job_kind(None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn acquire_job_kind(&self, kind: Option<JobKind>) -> Result<Option<JobSnapshot>, String> {
        self.acquire_filtered_job(kind)
            .map(|v| v.map(|(job, _)| job))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn acquire_local_inference_job(&self) -> Result<Option<JobSnapshot>, String> {
        self.acquire_filtered_job(None)
            .map(|v| v.map(|(job, _)| job))
    }

    pub fn acquire_owned_inference_job(
        &self,
    ) -> Result<Option<(JobSnapshot, super::meeting_access::MeetingWork)>, String> {
        if self.require_model_storage().is_err() {
            return Ok(None);
        }
        self.acquire_filtered_job(None)
    }

    fn acquire_filtered_job(
        &self,
        kind: Option<JobKind>,
    ) -> Result<Option<(JobSnapshot, super::meeting_access::MeetingWork)>, String> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        self.require_data_writable()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let unreserved = super::meeting_access::unreserved_sql(&transaction, "meeting_id")?;
        let recording_allowed = super::deletion::fence::audio_unreserved(
            &transaction,
            "recording_sessions.meeting_id",
        )?;
        let audio_jobs = unreserved_audio_job_sql(&transaction, "processing_jobs")?;
        let recording_active: bool = transaction.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM recording_sessions WHERE state IN ({RECORDING_ACTIVE}){unreserved} AND {recording_allowed})"),
            [], |row| row.get(0),
        ).map_err(|error| error.to_string())?;
        let job_active: bool = transaction.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE state IN ({}){unreserved}{audio_jobs})", executing_jobs()),
            [], |row| row.get(0),
        ).map_err(|error| error.to_string())?;
        if recording_active || job_active {
            return Ok(None);
        }
        // Preserve fixed historical jobs after audio deletion, but do not let
        // those queued entries starve another meeting or text-only work.
        let queued = {
            let mut query =
                JobStore::queued_job_candidates(&transaction, &unreserved, &audio_jobs)?;
            let mut rows = query
                .query(params![kind.map(JobKind::as_str)])
                .map_err(|e| e.to_string())?;
            let mut selected = None;
            let mut first_error = None;
            let mut count = 0;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                count += 1;
                if count > 4096 {
                    return Err("音声利用可否を確認する待機ジョブが安全上限を超えています".into());
                }
                let candidate = (|| {
                    let id: String = row.get(0).map_err(|e| e.to_string())?;
                    let meeting: String = row.get(1).map_err(|e| e.to_string())?;
                    if super::meeting_access::reserved(&transaction, &meeting)? {
                        return Ok(None);
                    }
                    let job_kind: String = row.get(4).map_err(|e| e.to_string())?;
                    #[cfg(any(unix, windows))]
                    if job_kind.parse::<JobKind>()?.needs_audio()
                        && (super::deletion::fence::audio_pending(&transaction, &meeting)?
                            || super::deletion::audio::source_deleted(&transaction, &meeting)?
                            || super::salvage_schema::meeting(&transaction, &meeting)?
                                .is_some_and(|record| record.audio_unavailable.is_some()))
                    {
                        return Ok(None);
                    }
                    #[cfg(not(any(unix, windows)))]
                    let _ = job_kind;
                    let analysis_id: Option<String> = row.get(2).map_err(|e| e.to_string())?;
                    let input_hash: String = row.get(3).map_err(|e| e.to_string())?;
                    validate_job_input(
                        &transaction,
                        &meeting,
                        analysis_id.as_deref(),
                        &input_hash,
                    )?;
                    verify_latest_checkpoint(&transaction, &id)?;
                    Ok::<_, String>(Some((id, meeting)))
                })();
                match candidate {
                    Ok(Some(item)) => {
                        selected = Some(item);
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        if let Ok(meeting) = row.get::<_, String>(1) {
                            self.startup_diagnostic(Some(&meeting), "processing_job", &error);
                        }
                        first_error.get_or_insert(error);
                    }
                }
            }
            if selected.is_none() {
                if let Some(error) = first_error {
                    return Err(error);
                }
            }
            selected
        };
        let Some((id, meeting_id)) = queued else {
            return Ok(None);
        };
        require_audio_source(
            &transaction,
            &load_job(&transaction, &id)?
                .ok_or("処理を読み込めません")?
                .kind,
            &meeting_id,
        )?;
        let owner = self.begin_meeting_work_locked(&transaction, &meeting_id, "job", Some(&id))?;
        let snapshot = JobStore::start_queued_job(&transaction, &id)?;
        transaction.commit().map_err(|error| error.to_string())?;
        mon_core::observation::job(&snapshot);
        Ok(Some((snapshot, owner)))
    }

    #[allow(dead_code)]
    pub fn request_pause_for_recording(&self) -> Result<bool, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        self.require_data_writable()?;
        let unreserved = super::meeting_access::unreserved_sql(&db, "meeting_id")?;
        let audio = unreserved_audio_job_sql(&db, "processing_jobs")?;
        JobStore::pause_running_for_recording(&db, &unreserved, &audio)
    }

    #[allow(dead_code)]
    pub fn save_job_checkpoint(
        &self,
        job_id: &str,
        expected_completed_units: i64,
        completed_units: i64,
        checkpoint: Value,
    ) -> Result<JobSnapshot, String> {
        if expected_completed_units < 0
            || completed_units < expected_completed_units
            || !checkpoint.is_object()
        {
            return Err("処理の再開位置が不正です".into());
        }
        let checkpoint_json =
            serde_json::to_string(&checkpoint).map_err(|error| error.to_string())?;
        if checkpoint_json.len() > MAX_CHECKPOINT_BYTES {
            return Err("再開情報が大きすぎます".into());
        }
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let snapshot = JobStore::save_job_checkpoint(
            &transaction,
            job_id,
            expected_completed_units,
            completed_units,
            &checkpoint_json,
        )?;
        transaction.commit().map_err(|error| error.to_string())?;
        mon_core::observation::job(&snapshot);
        Ok(snapshot)
    }

    #[allow(dead_code)]
    pub fn resume_job(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let job = load_job(&transaction, job_id)?.ok_or("処理が見つかりません")?;
        self.require_meeting_writable(&transaction, &job.meeting_id)?;
        let snapshot = JobStore::resume_job(&transaction, job_id)?;
        transaction.commit().map_err(|error| error.to_string())?;
        mon_core::observation::job(&snapshot);
        Ok(snapshot)
    }

    pub fn set_completion_progress(
        &self,
        id: &str,
        value: ExecutionProgress,
    ) -> Result<JobSnapshot, String> {
        JobStore::validate_execution_progress(&value)?;
        let job = self.get_job(id)?;
        self.job_store.set_completion_progress(id, job, value)
    }
    pub fn clear_completion_progress(&self, id: &str) {
        self.job_store.clear_completion_progress(id)
    }

    pub fn get_job(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        self.job_store.get_job(&connection, job_id)
    }

    /// The cancellation callback of a job that is running.
    pub fn job_cancellation<'a>(
        &'a self,
        job_id: &'a str,
        stopping: &'a dyn Fn() -> bool,
    ) -> Cancellation<'a, impl Fn() -> bool + 'a> {
        Cancellation::new(stopping, move || {
            self.job_is_running(job_id).unwrap_or(false)
        })
    }

    pub fn job_is_running(&self, job_id: &str) -> Result<bool, String> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        JobStore::job_is_running(&connection, job_id)
    }

    pub fn list_jobs(&self, meeting_id: &str) -> Result<Vec<JobSnapshot>, String> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        self.job_store.list_jobs(&connection, meeting_id)
    }

    /// Read-only notification census, independent of the selected meeting and
    /// the UI's 100-row history. Keep watched work after it becomes terminal,
    /// even when newer work in the same meeting has already been queued.
    pub fn notification_jobs(&self, watched: &[String]) -> Result<Vec<NotificationJob>, String> {
        if watched.iter().any(|id| uuid::Uuid::parse_str(id).is_err()) {
            return Err("解析通知の追跡対象が不正です".into());
        }
        let watched = serde_json::to_string(watched).map_err(|error| error.to_string())?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let kinds = sql_list(JobKind::ALL, |_| true);
        let unfinished = unfinished_jobs();
        // 設定は大きくなるので、形式の判定に要る値だけを読む。
        let format = crate::current_formats::job_format_sql("j.kind", "j.parameters_json");
        let mut query = connection.prepare(&format!(
            "WITH ranked AS (
                SELECT id, ROW_NUMBER() OVER (PARTITION BY meeting_id, kind ORDER BY created_at DESC, rowid DESC) AS position
                FROM processing_jobs WHERE kind IN ({kinds})
            )
            SELECT j.id, j.meeting_id, j.kind, j.state, j.operation_id, j.input_hash, j.spec_hash,
                j.completed_units, j.total_units, j.error_code, j.created_at, j.updated_at,
                j.output_analysis_id, j.pause_reason, j.retry_of_job_id, j.attempt,
                j.kind='transcription' AND json_extract(j.parameters_json, '$.mode') IS 'whisperWholeInput', m.title,
                {format}
            FROM processing_jobs j JOIN meetings m ON m.id = j.meeting_id
            WHERE j.kind IN ({kinds}) AND (
                j.state IN ({unfinished})
                OR j.id IN (SELECT id FROM ranked WHERE position = 1)
                OR j.id IN (SELECT value FROM json_each(?1))
            ) ORDER BY j.created_at DESC, j.rowid DESC"
        )).map_err(|error| error.to_string())?;
        let rows = query
            .query_map(params![watched], |row| {
                Ok((
                    NotificationJob {
                        job: job_from_row(row)?,
                        meeting_title: row.get(17)?,
                        analysis_operation: None,
                        follow_up_of: None,
                    },
                    row.get::<_, String>(18)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        let mut jobs = Vec::new();
        for row in rows {
            let (job, format) = row.map_err(|e| e.to_string())?;
            crate::current_formats::job(
                &job.job.kind,
                &serde_json::from_str(&format).map_err(|e| e.to_string())?,
            )?;
            jobs.push(job);
        }
        // 対応の問い合わせは、処理の ID をまとめて渡して1回ずつにする。
        let ids = serde_json::to_string(&jobs.iter().map(|job| &job.job.id).collect::<Vec<_>>())
            .map_err(|error| error.to_string())?;
        let mut operations = analysis_operations(&connection, &ids)?;
        let mut owners = follow_up::follow_up_owners(&connection, &ids)?;
        for job in &mut jobs {
            job.analysis_operation = operations.remove(&job.job.id);
            job.follow_up_of = owners.remove(&job.job.id);
            self.job_store.decorate_execution_progress(&mut job.job);
        }
        Ok(jobs)
    }

    pub fn fixed_job_input(&self, job_id: &str) -> Result<(JobSpec, Option<Value>), String> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|e| e.to_string())?;
        read_fixed_input(&transaction, job_id)
    }

    // Expensive file verification occurs before this transaction. Recheck the
    // exact DB snapshot before copying only its durable checkpoint references.
    pub fn enqueue_retry_job(
        &self,
        source: &JobSnapshot,
        verified_spec: &JobSpec,
        verified_checkpoint: Option<&Value>,
        operation_id: &str,
    ) -> Result<JobSnapshot, String> {
        if operation_id.trim().is_empty() || operation_id.len() > 128 {
            return Err("再試行の操作IDが不正です".into());
        }
        if verified_spec.kind == JobKind::Transcription {
            super::schema_43::verify_transcription_can_run(&verified_spec.parameters)?;
        }
        if mon_core::job::is_markdown(verified_spec) && !super::minutes_markdown::uuid(operation_id)
        {
            return Err("議事録Markdown再試行の操作IDが不正です".into());
        }
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        // 応答を失った再試行の照合は読むだけなので、止めている間も通す。
        let replayed: bool = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE operation_id=?1)",
                [operation_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !replayed {
            self.require_meeting_writable(&transaction, &source.meeting_id)?;
        }
        let next = match JobStore::enqueue_retry_job(
            &transaction,
            source,
            verified_spec,
            verified_checkpoint,
            operation_id,
        )? {
            RetryEnqueue::Existing(job) => return Ok(job),
            RetryEnqueue::New(job) => job,
        };
        transaction.commit().map_err(|e| e.to_string())?;
        mon_core::observation::job(&next);
        Ok(next)
    }

    // Retry parameters remain byte-for-byte fixed, including the original
    // generation request's operation ID. Resolve it through verified lineage,
    // rather than weakening the envelope's operation binding.
    pub fn fixed_job_initial_operation(&self, job_id: &str) -> Result<String, String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|e| e.to_string())?;
        JobStore::fixed_job_initial_operation(&tx, job_id)
    }

    pub fn request_job_pause(&self, job_id: &str, reason: &str) -> Result<JobSnapshot, String> {
        if !matches!(reason, "user" | "recording" | "exit") {
            return Err("一時停止理由が不正です".into());
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let job = load_job(&connection, job_id)?.ok_or("処理が見つかりません")?;
        self.require_meeting_open(&connection, &job.meeting_id)?;
        JobStore::request_job_pause(&connection, job_id, reason)
    }

    #[allow(dead_code)]
    pub fn finish_job(
        &self,
        job_id: &str,
        expected_completed_units: i64,
        outcome: &str,
        error_code: Option<&str>,
    ) -> Result<JobSnapshot, String> {
        if expected_completed_units < 0 {
            return Err("処理の再開位置が不正です".into());
        }
        match outcome {
            "cancelled" if error_code.is_some() => {
                return Err("取消にエラーコードは付けられません".into());
            }
            "failed"
                if error_code.is_none_or(|code| code.trim().is_empty() || code.len() > 128) =>
            {
                return Err("失敗にはエラーコードが必要です".into());
            }
            "failed" | "cancelled" => {}
            _ => return Err("処理の終了状態が不正です".into()),
        }
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let job = load_job(&transaction, job_id)?.ok_or("処理が見つかりません")?;
        self.require_meeting_open(&transaction, &job.meeting_id)?;
        let snapshot = JobStore::finish_job(
            &transaction,
            job_id,
            expected_completed_units,
            outcome,
            error_code,
        )?;
        transaction.commit().map_err(|error| error.to_string())?;
        mon_core::observation::job(&snapshot);
        Ok(snapshot)
    }
}

#[cfg(test)]
mod retry_tests;
#[cfg(test)]
mod tests;

impl Storage {
    pub fn optimization_version_for_operation(
        &self,
        meeting: &str,
        operation: &str,
    ) -> Result<Option<u32>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let value: Option<(String, String)> = db
            .query_row(
                "SELECT meeting_id,parameters_json FROM processing_jobs WHERE operation_id=?1",
                [operation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match value {
            None => Ok(Some(1)),
            Some((owner, json)) => {
                if owner != meeting {
                    return Err("操作IDが別の会議に属しています".into());
                }
                let value: Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
                let version =
                    value.get("diarization").unwrap_or(&value)["optimizationVersion"].as_u64();
                if version != Some(u64::from(crate::current_formats::OPTIMIZATION)) {
                    return Err("非対応の処理最適化情報です".into());
                }
                Ok(Some(crate::current_formats::OPTIMIZATION))
            }
        }
    }
}
