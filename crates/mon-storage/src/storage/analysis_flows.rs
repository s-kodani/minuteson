use super::*;
use rusqlite::Transaction;
use serde_json::Value;
pub mod plan;
mod publish;
pub mod regeneration;
pub(in crate::storage) use publish::speakers_separated;
#[cfg(test)]
pub(in crate::storage) use publish::{SPEAKERS_SEPARATED_SQL, UNUSED_SPEAKERS_SQL};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisFlow {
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
    /// この工程の失敗が話者分離のものか。エラーのお知らせの見出しに使う。
    pub speaker_separation: bool,
}

/// 以前の版の工程（`f`）のうち、文字起こしを終えたまま本文を公開せず、話者分離を待って止まったもの。
/// 話者分離へ引き渡す前に止まった工程と、初回の話者分離が失敗・取消で終わった工程が該当する。
/// 再生成の話者分離が失敗・取消で終わった工程は、現在の本文を置き換えないため含めない。
const STOPPED_EARLIER_FLOW: &str = "f.stage IN ('attention','diarization')
 AND json_type(f.plan_json,'$.whisper')='object' AND json_type(f.plan_json,'$.sherpa')='object'
 AND EXISTS(SELECT 1 FROM processing_jobs t WHERE t.id=f.transcription_job_id AND t.state='succeeded')
 AND (f.diarization_job_id IS NULL
   OR json_extract(f.plan_json,'$.replacement') IS NULL
      AND EXISTS(SELECT 1 FROM processing_jobs d WHERE d.id=f.diarization_job_id AND d.state IN ('failed','cancelled')))
 AND (json_extract(f.plan_json,'$.replacement') IS NOT NULL
   OR NOT EXISTS(SELECT 1 FROM meetings m WHERE m.id=f.meeting_id AND m.current_analysis_id IS NOT NULL))";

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
    let (trans, diar) = (load(trans)?, load(diar)?);
    let replacement_requested = plan
        .as_ref()
        .is_some_and(|p| p.get("replacement").is_some_and(|v| !v.is_null()));
    // 話者分離だけの工程は、固定条件に文字起こしを持たない。
    let separation = plan
        .as_ref()
        .is_some_and(|p| p.get("whisper").is_none_or(Value::is_null));
    let succeeded =
        |job: &Option<JobSnapshot>| job.as_ref().is_some_and(|j| j.state == "succeeded");
    // 再生成の置き換えは、文字起こしの完了で反映できる。以前の版の話者分離が
    // 実行中の工程は、その完了を待つ。
    let replacement_ready = matches!(
        stage.as_str(),
        "transcription" | "diarization" | "attention"
    ) && replacement_requested
        && succeeded(&trans)
        && (diar.is_none() || succeeded(&diar));
    let ready_to_publish = if separation {
        stage == "diarization" && succeeded(&diar)
    } else {
        replacement_ready && stage != "attention"
    };
    let speaker_separation = separation || diar.is_some();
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
        transcription_job: trans,
        diarization_job: diar,
        error_message,
        plan,
        ready_to_publish,
        replacement_requested,
        replacement_ready,
        speaker_separation,
    }))
}

impl Storage {
    /// 工程の結果を公開する。文字起こしだけの工程は候補を本文にし、話者分離を反映した会議では
    /// 保存済みの話者で割り当て直す。話者分離だけの工程と以前の版の工程は、話者分離の結果を反映する。
    /// 既存の本文と編集は、再生成の確認がない限り置き換えない。
    pub fn complete_analysis_flow(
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
        // 文字起こしだけの工程では、話者分離のモデルを読まない。
        let diarized = old.diarization_job.is_some();
        let followup = diarized.then(prepare);
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let current = read_flow(&tx, &old.meeting_id)?.ok_or("解析工程がありません")?;
        let stale = || Err("文字起こしの完了対象が変更されています".into());
        if current.id != old.id
            || current.lock_version != old.lock_version
            || current.diarization_job.is_some() != diarized
        {
            return stale();
        }
        let plan = crate::storage::analysis_flows::plan::saved_plan(
            current.plan.clone().ok_or("固定条件がありません")?,
            &current.profile,
        )?;
        let separation = plan.whisper.is_none();
        let ready = if separation {
            current.stage == "diarization"
        } else if diarized {
            current.stage == "diarization" || current.replacement_ready
        } else {
            current.stage == "transcription" || current.replacement_ready
        };
        if !ready {
            return stale();
        }
        let mut jobs = Vec::new();
        if !separation {
            jobs.push((
                current
                    .transcription_job
                    .as_ref()
                    .ok_or("文字起こしがありません")?,
                "transcription",
            ));
        }
        if let Some(job) = &current.diarization_job {
            jobs.push((job, "diarization"));
        } else if separation {
            return Err("話者分離がありません".into());
        }
        for (job, kind) in &jobs {
            if job.meeting_id != old.meeting_id || job.kind != *kind || job.state != "succeeded" {
                return Err("解析の完了を確認できません".into());
            }
            let (spec, _) = super::jobs::read_fixed_input(&tx, &job.id)?;
            let initial = super::jobs::initial_operation((*job).clone(), &spec, |parent_id| {
                let parent =
                    super::jobs::load_job(&tx, parent_id)?.ok_or("再試行元がありません")?;
                let (spec, _) = super::jobs::read_fixed_input(&tx, parent_id)?;
                Ok((parent, spec))
            })?;
            if initial != format!("flow:{}:{kind}", old.id) {
                return Err("文字起こしの実行対象が一致しません".into());
            }
        }
        let output = jobs
            .last()
            .and_then(|(job, _)| job.output_analysis_id.as_deref())
            .ok_or("発言一覧がありません")?;
        let head: Option<String> = tx
            .query_row(
                "SELECT current_analysis_id FROM meetings WHERE id=?1",
                params![old.meeting_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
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
        } else if !separation
            && (head.is_some() || super::drafts::load_draft(&tx, &old.meeting_id)?.is_some())
        {
            return Err(
                "既存の文字起こしと編集を保持しています。自動処理で上書きしません。".into(),
            );
        }
        // The reviewed stage is an internal terminal state. It and the public
        // head commit together; there is no observable candidate/adoption UI.
        tx.execute("UPDATE analysis_flows SET stage='review',error_message=NULL,lock_version=lock_version+1,updated_at=?1 WHERE id=?2 AND lock_version=?3", params![now_ms()?,old.id,old.lock_version]).map_err(|e| e.to_string())?;
        let (parent, hash): (Option<String>, String) = tx.query_row("SELECT parent_revision_id,content_hash FROM analysis_revisions WHERE id=?1 AND meeting_id=?2 AND publication_state='candidate'", params![output,old.meeting_id], |r|Ok((r.get(0)?, r.get(1)?))).map_err(|e|e.to_string())?;
        if super::revisions::analysis_content_hash(&tx, output)? != hash {
            return Err("文字起こし結果の内容が変更されています".into());
        }
        // 話者分離だけの工程は、開始時の本文と下書きのままなら候補をそのまま公開する。
        let unchanged = if separation {
            let (spec, _) = super::jobs::read_fixed_input(&tx, &jobs[0].0.id)?;
            let request: super::MinutesJobRequest =
                serde_json::from_value(spec.parameters["request"].clone())
                    .map_err(|e| e.to_string())?;
            let draft =
                super::drafts::load_draft(&tx, &old.meeting_id)?.map(|d| super::DraftStamp {
                    id: d.id,
                    lock_version: d.lock_version,
                });
            head.as_deref() == Some(request.expected_analysis_id.as_str())
                && draft == request.expected_draft
        } else if diarized {
            if !adoption_parent_matches(&tx, &old.meeting_id, output, head.as_deref())? {
                return Err("文字起こしの入力と保存先が一致しません".into());
            }
            true
        } else {
            if parent != head {
                return Err("文字起こしの入力と保存先が一致しません".into());
            }
            // 話者分離を反映した会議の再生成は、保存済みの話者で割り当て直した版を公開する。
            !(plan.replacement.is_some() && speakers_separated(&tx, &old.meeting_id)?)
        };
        let published = if unchanged {
            tx.execute(
                "UPDATE analysis_revisions SET publication_state='committed' WHERE id=?1",
                params![output],
            )
            .map_err(|e| e.to_string())?;
            output.to_owned()
        } else if separation {
            publish::merge_separated_speakers(&tx, &old.meeting_id, output)?
        } else {
            publish::reassign_saved_speakers(&tx, &old.meeting_id, output)?
        };
        if plan.replacement.is_some() || separation {
            tx.execute(
                "DELETE FROM working_drafts WHERE meeting_id=?1 AND target_kind='transcript'",
                params![old.meeting_id],
            )
            .map_err(|e| e.to_string())?;
        }
        let changed = tx.execute("UPDATE meetings SET current_analysis_id=?1,lock_version=lock_version+1,updated_at=?2 WHERE id=?3 AND current_analysis_id IS ?4", params![published,now_ms()?,old.meeting_id,head]).map_err(|e|e.to_string())?;
        if changed != 1 {
            return Err("文字起こしの保存先が変更されています".into());
        }
        // 登録した声の自動適用と話者の補完は、話者分離の反映に続けて行う。
        if let (Some(followup), Some(job)) = (&followup, &current.diarization_job) {
            let completion_enabled = super::jobs::read_fixed_input(&tx, &job.id)?.0.parameters
                ["diarization"]["completionAfter"]
                == true;
            super::post_analysis::record(
                &tx,
                &old.meeting_id,
                &published,
                completion_enabled,
                followup,
            )?;
        }
        let flow = read_flow(&tx, &old.meeting_id)?.ok_or("解析工程がありません")?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(regeneration::Publication::Published { flow })
    }
    pub fn analysis_flow(&self, meeting: &str) -> Result<Option<AnalysisFlow>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        read_flow(&db, meeting)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn ensure_analysis_flow(&self, meeting: &str) -> Result<AnalysisFlow, String> {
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
    pub fn preparation_progress(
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
    pub fn pending_analysis_flows(&self) -> Result<Vec<AnalysisFlow>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        // 終わった文字起こしの公開は音声を読まないため、音声を後で削除した会議も対象にする。
        // 音声の削除が終わっていない会議の工程は、削除の記録と照合できるよう書き換えない。
        let idle = super::deletion::fence::audio_unreserved(&db, "f.meeting_id")?;
        let mut query = db
            .prepare(&format!(
                "SELECT f.meeting_id FROM analysis_flows f WHERE (
                   f.stage IN ('pending','transcription','diarization') AND (EXISTS(SELECT 1 FROM meeting_audio_commits a WHERE a.meeting_id=f.meeting_id AND a.phase='cleaned') OR f.stage='transcription' AND EXISTS(SELECT 1 FROM processing_jobs t WHERE t.id=f.transcription_job_id AND t.state='succeeded'))
                   OR {STOPPED_EARLIER_FLOW}
                 ) AND {idle} ORDER BY f.created_at,f.rowid"
            ))
            .map_err(|e| e.to_string())?;
        let ids = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        ids.iter()
            .map(|id| read_flow(&db, id)?.ok_or("解析工程がありません".into()))
            .collect()
    }
    /// 会議の工程が、起動後に文字起こしの公開へ戻す以前の版の停止した工程か。
    pub fn stopped_earlier_flow(&self, meeting: &str) -> Result<bool, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM analysis_flows f WHERE f.meeting_id=?1 AND {STOPPED_EARLIER_FLOW})"),
            params![meeting],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    }
    pub fn update_analysis_flow(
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
    pub fn flow_job_by_operation(&self, operation: &str) -> Result<Option<JobSnapshot>, String> {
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
