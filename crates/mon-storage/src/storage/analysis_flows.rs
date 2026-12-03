use super::*;
use rusqlite::Transaction;
use serde_json::Value;
pub(crate) mod plan;
pub(crate) mod regeneration;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnalysisFlow {
    pub id: String,
    pub meeting_id: String,
    pub profile: String,
    pub stage: String,
    pub lock_version: i64,
    pub transcription_job: Option<JobSnapshot>,
    pub diarization_job: Option<JobSnapshot>,
    pub error_message: Option<String>,
    #[serde(skip)]
    pub plan: Option<Value>,
    pub ready_to_publish: bool,
    pub replacement_requested: bool,
    pub replacement_ready: bool,
}

pub(super) fn ensure_flow(db: &Connection, meeting: &str) -> Result<(), String> {
    let recorded: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM meetings WHERE id=?1 AND lifecycle IN ('recorded','imported'))",
            params![meeting],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !recorded {
        return Err("音声保存の完了後に解析を開始してください".into());
    }
    let now = now_ms()?;
    db.execute("INSERT INTO analysis_flows(id,meeting_id,stage,created_at,updated_at) VALUES(?1,?2,'pending',?3,?3) ON CONFLICT(meeting_id) DO NOTHING",params![Uuid::new_v4().to_string(),meeting,now]).map_err(|e|e.to_string())?;
    Ok(())
}

pub(super) fn read_flow(db: &Connection, meeting: &str) -> Result<Option<AnalysisFlow>, String> {
    let row:Option<(String,String,i64,Option<String>,Option<String>,Option<String>,Option<String>,Option<String>)>=db.query_row("SELECT id,stage,lock_version,transcription_job_id,diarization_job_id,error_message,plan_json,plan_hash FROM analysis_flows WHERE meeting_id=?1",params![meeting],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional().map_err(|e|e.to_string())?;
    let Some((id, stage, lock_version, trans, diar, error_message, text, hash)) = row else {
        return Ok(None);
    };
    let plan: Option<Value> = match (text, hash) {
        (Some(text), Some(hash))
            if text.len() <= 65536 && mon_core::hash::sha256_hex(text.as_bytes()) == hash =>
        {
            Some(serde_json::from_str(&text).map_err(|e| e.to_string())?)
        }
        (None, None) => None,
        _ => return Err("解析工程の固定条件が変更されています".into()),
    };
    let load = |id: Option<String>| -> Result<Option<JobSnapshot>, String> {
        id.map(|id| super::jobs::load_job(db, &id)?.ok_or("工程ジョブがありません".into()))
            .transpose()
    };
    let replacement_requested = plan
        .as_ref()
        .is_some_and(|p| p.get("replacement").is_some_and(|v| !v.is_null()));
    let replacement_ready = matches!(stage.as_str(), "diarization" | "attention")
        && replacement_requested
        && trans
            .as_deref()
            .map(|id| super::jobs::load_job(db, id))
            .transpose()?
            .flatten()
            .is_some_and(|j| j.state == "succeeded")
        && diar
            .as_deref()
            .map(|id| super::jobs::load_job(db, id))
            .transpose()?
            .flatten()
            .is_some_and(|j| j.state == "succeeded");
    let ready_to_publish = stage == "diarization" && replacement_ready;
    Ok(Some(AnalysisFlow {
        id,
        meeting_id: meeting.into(),
        // New work always uses the global model selection. A frozen plan is
        // execution evidence for this job, not a per-meeting preference.
        profile: plan
            .as_ref()
            .and_then(|p| p.get("profile"))
            .and_then(Value::as_str)
            .unwrap_or("standard")
            .into(),
        stage,
        lock_version,
        transcription_job: load(trans)?,
        diarization_job: load(diar)?,
        error_message,
        plan,
        ready_to_publish,
        replacement_requested,
        replacement_ready,
    }))
}

impl Storage {
    /// Resolve the choices made before saving audio to its actual track IDs.
    /// Only the initial pending flow uses these; regeneration has its own input.
    pub(crate) fn initial_speaker_counts(
        &self,
        meeting: &str,
        tracks: &[super::transcription::TrackPlan],
    ) -> Result<Vec<mon_core::job::TrackSettings>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let mut counts = Vec::new();
        for track in tracks {
            let (session, import): (Option<String>, Option<String>) = db.query_row(
                "SELECT session_id,import_id FROM audio_tracks WHERE id=?1 AND meeting_id=?2 AND kind=?3",
                params![track.id, meeting, track.kind],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).map_err(|e| e.to_string())?;
            let count = if let Some(import) = import {
                super::imports::read_options(&db, &import)?.num_speakers
            } else if let Some(session) = session {
                let text: String = db.query_row(
                    "SELECT capture_config_json FROM recording_sessions WHERE id=?1 AND meeting_id=?2",
                    params![session, meeting], |r| r.get(0),
                ).map_err(|e| e.to_string())?;
                let config: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
                serde_json::from_value::<Option<u32>>(
                    config.get("numSpeakers").cloned().unwrap_or(Value::Null),
                )
                .map_err(|_| "保存した会議全体の話者数が不正です")?
            } else {
                return Err("人数指定の保存音声がありません".into());
            };
            if count.is_some() {
                counts.push(mon_core::job::TrackSettings {
                    track_id: track.id.clone(),
                    num_speakers: count,
                });
            }
        }
        mon_core::job::checked_speaker_counts(&counts)
    }

    /// Finish the initial flow and publish its utterances atomically. The
    /// staging ASR output is private to the handoff: no user adoption step.
    /// Existing public text/edit drafts are never replaced by background work.
    pub(crate) fn complete_analysis_flow(
        &self,
        old: &AnalysisFlow,
        prepare: impl FnOnce() -> super::post_analysis::Prepared,
    ) -> Result<AnalysisFlow, String> {
        self.complete_analysis_flow_with_confirmation(old, None, prepare)?
            .published()
    }
    fn complete_analysis_flow_with_confirmation(
        &self,
        old: &AnalysisFlow,
        confirmed_target: Option<&regeneration::Target>,
        prepare: impl FnOnce() -> super::post_analysis::Prepared,
    ) -> Result<regeneration::Publication, String> {
        let followup = prepare();
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let current = read_flow(&tx, &old.meeting_id)?.ok_or("解析工程がありません")?;
        if current.id != old.id
            || current.lock_version != old.lock_version
            || !(current.stage == "diarization" || current.replacement_ready)
        {
            return Err("文字起こしの完了対象が変更されています".into());
        }
        let trans = current
            .transcription_job
            .as_ref()
            .ok_or("文字起こしがありません")?;
        let diar = current
            .diarization_job
            .as_ref()
            .ok_or("話者分離がありません")?;
        for (job, kind) in [(trans, "transcription"), (diar, "diarization")] {
            if job.meeting_id != old.meeting_id || job.kind != kind || job.state != "succeeded" {
                return Err("解析の完了を確認できません".into());
            }
            let (spec, _) = super::jobs::read_fixed_input(&tx, &job.id)?;
            let initial = super::jobs::initial_operation(job.clone(), &spec, |parent_id| {
                let parent =
                    super::jobs::load_job(&tx, parent_id)?.ok_or("再試行元がありません")?;
                let (spec, _) = super::jobs::read_fixed_input(&tx, parent_id)?;
                Ok((parent, spec))
            })?;
            if initial != format!("flow:{}:{kind}", old.id) {
                return Err("文字起こしの実行対象が一致しません".into());
            }
        }
        let output = diar
            .output_analysis_id
            .as_deref()
            .ok_or("発言一覧がありません")?;
        let head: Option<String> = tx
            .query_row(
                "SELECT current_analysis_id FROM meetings WHERE id=?1",
                params![old.meeting_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let plan = crate::storage::analysis_flows::plan::saved_plan(
            current.plan.clone().ok_or("固定条件がありません")?,
            &current.profile,
        )?;
        if let Some(target) = &plan.replacement {
            if let Some(confirmed) = confirmed_target {
                // Consent covers edits to this transcript, never a different
                // public head. Keep the frozen execution plan unchanged.
                if confirmed.analysis_id != target.analysis_id {
                    return Err("置き換え対象の文字起こしが変更されています".into());
                }
                regeneration::require_target(&tx, &old.meeting_id, confirmed)?;
            } else {
                let latest = regeneration::target(&tx, &old.meeting_id)?;
                if latest.as_ref() != Some(target) {
                    let latest = latest.ok_or("置き換え対象の文字起こしがありません")?;
                    if latest.analysis_id != target.analysis_id {
                        return Err("置き換え対象の文字起こしが変更されています".into());
                    }
                    let meeting_title = tx
                        .query_row(
                            "SELECT title FROM meetings WHERE id=?1",
                            params![old.meeting_id],
                            |r| r.get(0),
                        )
                        .map_err(|e| e.to_string())?;
                    return Ok(regeneration::Publication::ConfirmationRequired {
                        flow: current,
                        target: latest,
                        meeting_title,
                    });
                }
            }
        } else if head.is_some() || super::drafts::load_draft(&tx, &old.meeting_id)?.is_some() {
            return Err(
                "既存の文字起こしと編集を保持しています。自動処理で上書きしません。".into(),
            );
        }
        // The reviewed stage is an internal terminal state. It and the public
        // head commit together; there is no observable candidate/adoption UI.
        tx.execute("UPDATE analysis_flows SET stage='review',error_message=NULL,lock_version=lock_version+1,updated_at=?1 WHERE id=?2 AND lock_version=?3", params![now_ms()?,old.id,old.lock_version]).map_err(|e| e.to_string())?;
        if !adoption_parent_matches(&tx, &old.meeting_id, output, head.as_deref())? {
            return Err("文字起こしの入力と保存先が一致しません".into());
        }
        let hash: String = tx.query_row("SELECT content_hash FROM analysis_revisions WHERE id=?1 AND meeting_id=?2 AND publication_state='candidate'", params![output,old.meeting_id], |r|r.get(0)).map_err(|e|e.to_string())?;
        if super::revisions::analysis_content_hash(&tx, output)? != hash {
            return Err("文字起こし結果の内容が変更されています".into());
        }
        tx.execute(
            "UPDATE analysis_revisions SET publication_state='committed' WHERE id=?1",
            params![output],
        )
        .map_err(|e| e.to_string())?;
        if plan.replacement.is_some() {
            tx.execute(
                "DELETE FROM working_drafts WHERE meeting_id=?1 AND target_kind='transcript'",
                params![old.meeting_id],
            )
            .map_err(|e| e.to_string())?;
        }
        let changed = tx.execute("UPDATE meetings SET current_analysis_id=?1,lock_version=lock_version+1,updated_at=?2 WHERE id=?3 AND current_analysis_id IS ?4", params![output,now_ms()?,old.meeting_id,head]).map_err(|e|e.to_string())?;
        if changed != 1 {
            return Err("文字起こしの保存先が変更されています".into());
        }
        let completion_enabled = super::jobs::read_fixed_input(&tx, &diar.id)?.0.parameters
            ["diarization"]["completionAfter"]
            == true;
        super::post_analysis::record(&tx, &old.meeting_id, output, completion_enabled, &followup)?;
        let flow = read_flow(&tx, &old.meeting_id)?.ok_or("解析工程がありません")?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(regeneration::Publication::Published { flow })
    }
    pub(crate) fn analysis_flow(&self, meeting: &str) -> Result<Option<AnalysisFlow>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        read_flow(&db, meeting)
    }
    #[cfg(test)]
    pub(crate) fn ensure_analysis_flow(&self, meeting: &str) -> Result<AnalysisFlow, String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        ensure_flow(&tx, meeting)?;
        let flow = read_flow(&tx, meeting)?.ok_or("解析工程がありません")?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(flow)
    }
    pub(crate) fn preparation_progress(
        &self,
    ) -> Result<Vec<mon_core::observation::AnalysisPreparationProgress>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let mut q=db.prepare("SELECT f.meeting_id,f.id,m.title,f.created_at,f.transcription_job_id IS NOT NULL FROM analysis_flows f JOIN meetings m ON m.id=f.meeting_id LEFT JOIN processing_jobs j ON j.id=f.transcription_job_id WHERE f.stage IN ('pending','transcription') AND (f.transcription_job_id IS NULL OR j.state IN ('queued','running'))").map_err(|e|e.to_string())?;
        let rows = q
            .query_map([], |r| {
                Ok(mon_core::observation::AnalysisPreparationProgress {
                    meeting_id: r.get(0)?,
                    operation_id: r.get(1)?,
                    meeting_title: r.get(2)?,
                    started_at_ms: r.get(3)?,
                    phase: "waiting".into(),
                    completed: None,
                    total: None,
                    sequence: if r.get::<_, bool>(4)? {
                        u32::MAX as u64
                    } else {
                        0
                    },
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }
    pub(crate) fn pending_analysis_flows(&self) -> Result<Vec<AnalysisFlow>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let mut query=db.prepare("SELECT f.meeting_id FROM analysis_flows f WHERE f.stage IN ('pending','transcription','diarization') AND EXISTS(SELECT 1 FROM meeting_audio_commits a WHERE a.meeting_id=f.meeting_id AND a.phase='cleaned') ORDER BY f.created_at,f.rowid").map_err(|e|e.to_string())?;
        let ids = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        ids.iter()
            .map(|id| read_flow(&db, id)?.ok_or("解析工程がありません".into()))
            .collect()
    }
    pub(crate) fn update_analysis_flow(
        &self,
        old: &AnalysisFlow,
        stage: &str,
        plan: Option<Value>,
        trans: Option<&JobSnapshot>,
        diar: Option<&JobSnapshot>,
        error: Option<&str>,
    ) -> Result<AnalysisFlow, String> {
        for (job, kind) in [(trans, "transcription"), (diar, "diarization")] {
            if let Some(job) = job {
                if job.meeting_id != old.meeting_id
                    || job.kind != kind
                    || self.fixed_job_initial_operation(&job.id)?
                        != format!("flow:{}:{kind}", old.id)
                {
                    return Err("解析工程のジョブ由来が一致しません".into());
                }
            }
        }
        let text = plan
            .map(|p| serde_json::to_string(&p))
            .transpose()
            .map_err(|e| e.to_string())?;
        let hash = text
            .as_ref()
            .map(|t| mon_core::hash::sha256_hex(t.as_bytes()));
        let message = error.map(|e| e.chars().take(2000).collect::<String>());
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let current = read_flow(&tx, &old.meeting_id)?.ok_or("解析工程がありません")?;
        if current.id != old.id || current.lock_version != old.lock_version {
            return Err("確認後に解析工程が変化しています。再読込してください".into());
        }
        let next_plan: Option<Value> = text
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?;
        if current.plan.is_some() && next_plan != current.plan {
            return Err("保存済みの解析工程条件は変更できません".into());
        }
        if current.plan.is_none() {
            if let Some(value) = &next_plan {
                super::model_profiles::jobs::gate_plan(&tx, &current.profile, value)?;
            }
        }
        let changed=tx.execute("UPDATE analysis_flows SET stage=?1,plan_json=?2,plan_hash=?3,transcription_job_id=?4,diarization_job_id=?5,error_message=?6,lock_version=lock_version+1,updated_at=?7 WHERE id=?8 AND meeting_id=?9 AND lock_version=?10",params![stage,text,hash,trans.map(|j|&j.id),diar.map(|j|&j.id),message,now_ms()?,old.id,old.meeting_id,old.lock_version]).map_err(|e|e.to_string())?;
        if changed != 1 {
            return Err("確認後に解析工程が変化しています。再読込してください".into());
        }
        let flow = read_flow(&tx, &old.meeting_id)?.ok_or("解析工程がありません")?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(flow)
    }
    pub(crate) fn flow_job_by_operation(
        &self,
        operation: &str,
    ) -> Result<Option<JobSnapshot>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let id: Option<String> = db
            .query_row(
                "SELECT id FROM processing_jobs WHERE operation_id=?1",
                params![operation],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        id.map(|id| super::jobs::load_job(&db, &id)?.ok_or("解析ジョブがありません".into()))
            .transpose()
    }
}

// The final candidate's immediate source remains the unadopted ASR output.
// Permit explicit adoption against that output's original public parent only
// for a verified, completed flow. Do not relax unrelated candidate checks.
pub(super) fn adoption_parent_matches(
    tx: &Transaction<'_>,
    meeting: &str,
    revision: &str,
    current: Option<&str>,
) -> Result<bool, String> {
    let Some(flow) = read_flow(tx, meeting)? else {
        return Ok(false);
    };
    let row:Option<(String,String,String)>=tx.query_row("SELECT f.transcription_job_id,f.diarization_job_id,a.parent_revision_id FROM analysis_flows f JOIN processing_jobs d ON d.id=f.diarization_job_id JOIN analysis_revisions a ON a.id=d.output_analysis_id WHERE f.meeting_id=?1 AND f.stage='review' AND d.state='succeeded' AND d.output_analysis_id=?2",params![meeting,revision],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|e|e.to_string())?;
    let Some((trans, diar, source)) = row else {
        return Ok(false);
    };
    let trans = super::jobs::load_job(tx, &trans)?.ok_or("文字起こしジョブがありません")?;
    if trans.kind != "transcription"
        || trans.state != "succeeded"
        || trans.meeting_id != meeting
        || trans.output_analysis_id.as_deref() != Some(&source)
    {
        return Err("引継ぎ元の由来が不正です".into());
    }
    super::jobs::read_fixed_input(tx, &trans.id)?;
    let (spec, _) = super::jobs::read_fixed_input(tx, &diar)?;
    let job = super::jobs::load_job(tx, &diar)?.ok_or("話者分離ジョブがありません")?;
    let initial = super::jobs::initial_operation(job, &spec, |parent_id| {
        let parent = super::jobs::load_job(tx, parent_id)?.ok_or("再試行元がありません")?;
        let (spec, _) = super::jobs::read_fixed_input(tx, parent_id)?;
        Ok((parent, spec))
    })?;
    if initial != format!("flow:{}:diarization", flow.id) {
        return Err("工程の話者分離操作が一致しません".into());
    }
    let fixed = super::diarization::read_input(tx, &spec)?;
    if fixed.parent_id != source {
        return Err("固定入力と引継ぎ元が一致しません".into());
    }
    let (parent,hash):(Option<String>,String)=tx.query_row("SELECT parent_revision_id,content_hash FROM analysis_revisions WHERE id=?1 AND meeting_id=?2",params![source,meeting],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|e.to_string())?;
    if super::revisions::analysis_content_hash(tx, &source)? != hash {
        return Err("引継ぎ元の内容が変更されています".into());
    }
    Ok(parent.as_deref() == current)
}

#[cfg(all(test, unix))]
#[path = "../storage_integration_tests/retained/analysis_flow_tests.rs"]
pub(super) mod tests;
