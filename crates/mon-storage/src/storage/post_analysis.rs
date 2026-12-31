//! Durable follow-ups belong to a particular saved transcript, never a scan of
//! old meetings under today's preferences. Job insertion advances intent in the
//! same transaction; a lost response can only read the same operation again.
use super::*;
use mon_models::engine::{embedding::ExtractorConfig, resident, sherpa::SherpaConfig};

const INPUT_CHANGED: &str = "編集内容や人物登録が変わったため、後続処理を停止しました。保存済みの文字起こしと編集は保持されています。発言一覧の「声の登録・照合」で最新の内容を照合できます。話者補完からやり直すには「話者分離を実行」を選んでください。";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Execution {
    pub engine: SherpaConfig,
    pub extractor: ExtractorConfig,
    pub managed: Option<model_profiles::jobs::Snapshot>,
    pub runtime: Option<resident::Snapshot>,
}
pub struct Prepared {
    pub preferences: serde_json::Value,
    pub execution: Result<Execution, String>,
}
macro_rules! intent_types {
    ($visibility:vis) => {
        #[derive(Clone, Debug, Serialize, Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        $visibility struct Policy {
            pub schema_version: u32,
            pub completion_enabled: bool,
            pub completion: completion_preferences::CompletionPreferences,
            pub matching: voice_preferences::VoiceMatchingPreferences,
            pub book_hash: String,
            pub execution: Option<Execution>,
        }
        #[derive(Clone, Debug)]
        $visibility struct Intent {
            pub id: String,
            pub meeting_id: String,
            // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
            #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
            pub analysis_id: String,
            pub current_analysis_id: String,
            pub working_hash: String,
            pub phase: String,
            pub completion_operation_id: String,
            pub matching_operation_id: String,
            pub completion_job_id: Option<String>,
            pub matching_job_id: Option<String>,
            pub policy: Policy,
        }

    };
}

#[cfg(feature = "test-support")]
intent_types!(pub);
#[cfg(not(feature = "test-support"))]
intent_types!(pub(crate));

pub(super) fn record(
    tx: &rusqlite::Transaction<'_>,
    meeting: &str,
    analysis: &str,
    enabled: bool,
    prepared: &Prepared,
) -> Result<(), String> {
    let current = serde_json::to_value(diarization_preferences::load(tx)?.payload.standard)
        .map_err(|e| e.to_string())?;
    let result = if current != prepared.preferences {
        Err("後続処理の準備中にモデル設定が変更されました。解析結果は保存済みです".to_owned())
    } else {
        prepared.execution.clone()
    };
    record_fixed(tx, meeting, analysis, enabled, result)
}
fn record_fixed(
    tx: &rusqlite::Transaction<'_>,
    meeting: &str,
    analysis: &str,
    enabled: bool,
    result: Result<Execution, String>,
) -> Result<(), String> {
    // 反映した版は、同じトランザクションで照合または作成している。
    let (_, _, working_hash) = voice::stored_working(tx, meeting)?;
    let any_voice: bool = tx
        .query_row("SELECT EXISTS(SELECT 1 FROM voice_samples)", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    let phase = if !enabled && !any_voice {
        "completed"
    } else if enabled {
        "completion_pending"
    } else {
        "matching_pending"
    };
    let error = result.as_ref().err().cloned();
    let policy = Policy {
        schema_version: 1,
        completion_enabled: enabled,
        completion: completion_preferences::load(tx)?.payload,
        matching: voice_preferences::load(tx)?.payload,
        book_hash: voice::matching_book_hash(tx)?,
        execution: result.ok(),
    };
    let text = serde_json::to_string(&policy).map_err(|e| e.to_string())?;
    if text.len() > 1024 * 1024 {
        return Err("後続処理の固定条件が上限を超えています".into());
    }
    let now = now_ms()?;
    tx.execute("INSERT INTO post_analysis_intents(id,meeting_id,analysis_id,current_analysis_id,working_hash,spec_json,spec_hash,phase,completion_operation_id,matching_operation_id,error_message,created_at,updated_at) VALUES(?1,?2,?3,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11) ON CONFLICT(analysis_id) DO NOTHING",
        params![Uuid::new_v4().to_string(),meeting,analysis,working_hash,text,mon_core::hash::sha256_hex(text.as_bytes()),phase,Uuid::new_v4().to_string(),Uuid::new_v4().to_string(),error,now]).map_err(|e|e.to_string())?;
    Ok(())
}

pub(super) fn handoff_after_consolidation(
    tx: &rusqlite::Transaction<'_>,
    source: &AnalysisView,
    draft: Option<&TranscriptDraft>,
) -> Result<(), String> {
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM post_analysis_intents WHERE meeting_id=?1 AND current_analysis_id=?2 AND phase IN ('completion_pending','matching_pending'))",
        params![source.meeting_id, source.id],
        |row| row.get(0),
    ).map_err(|e| e.to_string())?;
    if !pending {
        return Ok(());
    }
    let previous = voice::working_hash(source, draft)?;
    let (current, _, working) = voice::stored_working(tx, &source.meeting_id)?;
    // 統合前の確定版と下書きが固定条件に一致する場合だけ、統合後の版を引き継ぐ。
    tx.execute(
        "UPDATE post_analysis_intents SET current_analysis_id=?1,working_hash=?2,updated_at=?3
         WHERE meeting_id=?4 AND current_analysis_id=?5 AND working_hash=?6
           AND phase IN ('completion_pending','matching_pending')",
        params![
            current.id,
            working,
            now_ms()?,
            source.meeting_id,
            source.id,
            previous
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
pub(super) fn record_after_completion(
    tx: &rusqlite::Transaction<'_>,
    spec: &JobSpec,
    plan: &super::speaker_completion::Plan,
    analysis: &str,
) -> Result<(), String> {
    record_fixed(
        tx,
        &spec.meeting_id,
        analysis,
        false,
        Ok(Execution {
            engine: plan.engine.clone(),
            extractor: plan.extractor.clone(),
            managed: model_profiles::jobs::read(&spec.profile_snapshot)?,
            runtime: plan.resident_runtime.clone(),
        }),
    )
}
fn read(db: &Connection, id: &str) -> Result<Intent, String> {
    db.query_row("SELECT id,meeting_id,analysis_id,current_analysis_id,working_hash,phase,completion_operation_id,matching_operation_id,completion_job_id,matching_job_id,spec_json,spec_hash FROM post_analysis_intents WHERE id=?1",[id],|r|{
        let text:String=r.get(10)?;let hash:String=r.get(11)?;
        let decode=|e:String|rusqlite::Error::FromSqlConversionFailure(10,rusqlite::types::Type::Text,Box::new(std::io::Error::other(e)));
        if text.len()>1024*1024 || mon_core::hash::sha256_hex(text.as_bytes())!=hash {return Err(decode("後続処理の固定条件が変更されています".into()));}
        let policy:Policy=serde_json::from_str(&text).map_err(|e|decode(e.to_string()))?;
        if policy.schema_version!=1 || !jobs::valid_hash(&policy.book_hash) {return Err(decode("未対応または不正な後続処理形式です".into()));}
        policy.completion.validate().and_then(|_|policy.matching.validate()).map_err(decode)?;
        Ok(Intent{id:r.get(0)?,meeting_id:r.get(1)?,analysis_id:r.get(2)?,current_analysis_id:r.get(3)?,working_hash:r.get(4)?,phase:r.get(5)?,completion_operation_id:r.get(6)?,matching_operation_id:r.get(7)?,completion_job_id:r.get(8)?,matching_job_id:r.get(9)?,policy})
    }).map_err(|e|e.to_string())
}

/// Validate relational ownership as well as JSON integrity. The schema-35
/// portable reader deliberately has no intent table.
pub(in crate::storage) fn validate(db: &Connection) -> Result<(), String> {
    let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='post_analysis_intents' AND type='table')",[],|r|r.get(0)).map_err(|e|e.to_string())?;
    if !exists {
        return Ok(());
    }
    for sql in [
        "SELECT EXISTS(SELECT 1 FROM post_analysis_intents i JOIN analysis_revisions a ON a.id=i.analysis_id JOIN analysis_revisions c ON c.id=i.current_analysis_id WHERE a.meeting_id!=i.meeting_id OR c.meeting_id!=i.meeting_id OR a.publication_state!='committed' OR c.publication_state!='committed')",
        "SELECT EXISTS(SELECT 1 FROM post_analysis_intents i JOIN processing_jobs j ON j.id=i.completion_job_id WHERE j.meeting_id!=i.meeting_id OR j.kind!='speaker_completion' OR j.operation_id!=i.completion_operation_id)",
        "SELECT EXISTS(SELECT 1 FROM post_analysis_intents i JOIN processing_jobs j ON j.id=i.matching_job_id WHERE j.meeting_id!=i.meeting_id OR j.kind!='voice_matching' OR j.operation_id!=i.matching_operation_id)",
        "SELECT EXISTS(SELECT 1 FROM post_analysis_intents WHERE (phase='completion_enqueued' AND completion_job_id IS NULL) OR (phase='matching_enqueued' AND matching_job_id IS NULL) OR completion_operation_id=matching_operation_id)",
    ] {if db.query_row(sql,[],|r|r.get::<_,bool>(0)).map_err(|e|e.to_string())? {return Err("後続処理の会議・解析版・操作またはジョブの参照が一致しません".into());}}
    let mut q = db
        .prepare("SELECT id FROM post_analysis_intents ORDER BY rowid")
        .map_err(|e| e.to_string())?;
    let ids = q
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    for id in ids {
        read(db, &id.map_err(|e| e.to_string())?)?;
    }
    Ok(())
}
impl Intent {
    pub(super) fn verified_execution(&self) -> Result<Execution, String> {
        let fixed = self.execution()?;
        fixed.engine.verify(&|| false)?;
        Ok(fixed.clone())
    }

    pub(crate) fn execution(&self) -> Result<&Execution, String> {
        self.policy
            .execution
            .as_ref()
            .ok_or("後続処理のモデル準備を確認できません。解析結果は保存されています".into())
    }
    pub(crate) fn check(
        &self,
        tx: &rusqlite::Transaction<'_>,
        analysis: &str,
        working: &str,
    ) -> Result<(), String> {
        let current = read(tx, &self.id)?;
        if self.current_analysis_id != analysis
            || self.working_hash != working
            || current.current_analysis_id != self.current_analysis_id
            || current.working_hash != self.working_hash
            || current.phase != self.phase
            || !voice::matching_book_hash_matches(tx, &self.policy.book_hash)?
        {
            return Err(INPUT_CHANGED.into());
        }
        Ok(())
    }
    pub(crate) fn enqueued(
        &self,
        tx: &rusqlite::Transaction<'_>,
        job: &str,
        completion: bool,
    ) -> Result<(), String> {
        let saved = jobs::load_job(tx, job)?.ok_or("後続処理のジョブがありません")?;
        let expected_kind = if completion {
            JobKind::SpeakerCompletion
        } else {
            JobKind::VoiceMatching
        };
        let expected_operation = if completion {
            &self.completion_operation_id
        } else {
            &self.matching_operation_id
        };
        if saved.meeting_id != self.meeting_id
            || saved.kind != expected_kind
            || &saved.operation_id != expected_operation
        {
            return Err("後続処理とジョブの会議・種別・操作が一致しません".into());
        }
        let sql = if completion {
            "UPDATE post_analysis_intents SET phase='completion_enqueued',completion_job_id=?1,updated_at=?2 WHERE id=?3 AND phase='completion_pending'"
        } else {
            "UPDATE post_analysis_intents SET phase='matching_enqueued',matching_job_id=?1,updated_at=?2 WHERE id=?3 AND phase='matching_pending'"
        };
        if tx
            .execute(sql, params![job, now_ms()?, self.id])
            .map_err(|e| e.to_string())?
            != 1
        {
            return Err("後続処理の受付が競合しました".into());
        }
        Ok(())
    }
}

#[cfg(feature = "test-support")]
pub(crate) mod test_support;

#[cfg(all(any(unix, windows), feature = "test-support"))]
pub(crate) mod test_support_flow;

impl Storage {
    fn followup_phase(
        &self,
        intent: &Intent,
        phase: &str,
        error: Option<&str>,
    ) -> Result<bool, String> {
        let id = &intent.id;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        // 補完や自動発言統合が引き継いだ意図を、古い状態から上書きしない。
        let changed=tx.execute(
            "UPDATE post_analysis_intents SET phase=?1,error_message=?2,updated_at=?3 WHERE id=?4 AND phase=?5 AND current_analysis_id=?6 AND working_hash=?7",
            params![phase, error, now_ms()?, id,intent.phase,intent.current_analysis_id,intent.working_hash],
        )
        .map_err(|e| e.to_string())?;
        if error.is_some() && changed == 1 {
            tx.execute(
                "UPDATE analysis_flows SET error_message=?1 WHERE stage='review' AND meeting_id=(
                   SELECT i.meeting_id FROM post_analysis_intents i WHERE i.id=?2 AND NOT EXISTS(
                     SELECT 1 FROM post_analysis_intents newer WHERE newer.meeting_id=i.meeting_id AND newer.rowid>i.rowid
                   )
                 )",
                params![error,id],
            ).map_err(|e|e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(changed == 1)
    }
    pub fn drain_post_analysis(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        // Publication callbacks and the worker can both request a drain. A
        // successful phase change must not become another caller's permanent
        // failure. Wait so this caller also sees intents saved after the first
        // drain took its list; cancellation leaves their durable rows pending.
        let _drain = loop {
            match self.post_analysis_drain.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::WouldBlock) => {
                    if cancelled() {
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
            }
        };
        self.require_data_writable()?;
        let ids = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            let mut q=db.prepare("SELECT id FROM post_analysis_intents WHERE phase IN ('completion_pending','completion_enqueued','matching_pending','matching_enqueued') ORDER BY created_at,rowid LIMIT 4097").map_err(|e|e.to_string())?;
            let rows = q
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            let v = rows
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if v.len() > 4096 {
                return Err("後続処理の確認件数が上限を超えています".into());
            }
            v
        };
        for id in ids {
            for _ in 0..4 {
                if cancelled() {
                    return Ok(());
                }
                let (intent, _meeting_work) = {
                    let db = self
                        .connection
                        .lock()
                        .map_err(|_| "DBロックを取得できません")?;
                    let exists: bool = db
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM post_analysis_intents WHERE id=?1)",
                            [&id],
                            |row| row.get(0),
                        )
                        .map_err(|e| e.to_string())?;
                    if !exists {
                        break;
                    } // A concurrent meeting deletion already removed it.
                    let intent = read(&db, &id)?;
                    // Check and lease while holding the DB lock used to reserve
                    // meetings, so a reversible review cannot race with writes.
                    if super::meeting_access::reserved(&db, &intent.meeting_id)? {
                        break;
                    }
                    let owner = self.begin_meeting_work_locked(
                        &db,
                        &intent.meeting_id,
                        "post_analysis",
                        None,
                    )?;
                    (intent, owner)
                };
                if !matches!(
                    intent.phase.as_str(),
                    "completion_pending"
                        | "completion_enqueued"
                        | "matching_pending"
                        | "matching_enqueued"
                ) {
                    break;
                }
                if let Err(error) = self.advance_followup(&intent) {
                    let phase = if error == INPUT_CHANGED {
                        "stale"
                    } else {
                        "blocked"
                    };
                    if self.followup_phase(&intent, phase, Some(&error))? {
                        mon_core::observation::report_error("post_analysis", &error);
                        break;
                    }
                }
                let next = {
                    let db = self
                        .connection
                        .lock()
                        .map_err(|_| "DBロックを取得できません")?;
                    read(&db, &id)?
                };
                if next.phase == intent.phase
                    && next.current_analysis_id == intent.current_analysis_id
                    && next.working_hash == intent.working_hash
                {
                    break;
                }
            }
        }
        Ok(())
    }

    fn check_followup_inputs(&self, intent: &Intent) -> Result<(), String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        // 後続の受付が中身を照合する。ここは固定条件との比較だけにする。
        let (view, _, hash) = voice::stored_working(&tx, &intent.meeting_id)?;
        intent.check(&tx, &view.id, &hash)
    }

    fn advance_followup(&self, intent: &Intent) -> Result<(), String> {
        if matches!(
            intent.phase.as_str(),
            "completion_enqueued" | "matching_enqueued"
        ) {
            let completion = intent.phase == "completion_enqueued";
            let job = self.get_job(
                if completion {
                    intent.completion_job_id.as_deref()
                } else {
                    intent.matching_job_id.as_deref()
                }
                .ok_or("後続ジョブの参照がありません")?,
            )?;
            if job.state == "failed" {
                // 実行中に編集・登録が変わった場合も、最新の条件でやり直す案内を出す。
                self.check_followup_inputs(intent)?;
            }
            if matches!(job.state.as_str(), "failed" | "cancelled") {
                return Err(
                    "後続処理が完了していません。「話者分離を実行」で対象を再確認してください"
                        .into(),
                );
            }
            if job.state != "succeeded" {
                return Ok(());
            }
            if !completion {
                self.followup_phase(intent, "completed", None)?;
                return Ok(());
            }
            let mut db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            let tx = db.transaction().map_err(|e| e.to_string())?;
            let (view, _, hash) = voice::stored_working(&tx, &intent.meeting_id)?;
            let expected = job
                .output_analysis_id
                .as_deref()
                .unwrap_or(&intent.current_analysis_id);
            if view.id != expected
                || (job.output_analysis_id.is_none() && hash != intent.working_hash)
            {
                drop(tx);
                drop(db);
                self.followup_phase(intent, "stale", Some(INPUT_CHANGED))?;
                return Ok(());
            }
            tx.execute("UPDATE post_analysis_intents SET phase='matching_pending',current_analysis_id=?1,working_hash=?2,updated_at=?3 WHERE id=?4 AND phase='completion_enqueued'",params![view.id,hash,now_ms()?,intent.id]).map_err(|e|e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            return Ok(());
        }
        self.check_followup_inputs(intent)?;
        if intent.phase == "completion_pending" {
            if self.enqueue_completion_intent(intent)?.is_none() {
                self.followup_phase(intent, "matching_pending", None)?;
            }
        } else if intent.phase == "matching_pending" {
            let context = self.voice_context(&intent.meeting_id)?;
            if context.windows.is_empty() || context.people.iter().all(|p| p.samples.is_empty()) {
                self.followup_phase(intent, "completed", None)?;
                return Ok(());
            }
            self.start_automatic_voice_intent(
                voice::Start {
                    meeting_id: intent.meeting_id.clone(),
                    operation_id: intent.matching_operation_id.clone(),
                    analysis_id: intent.current_analysis_id.clone(),
                    working_hash: intent.working_hash.clone(),
                    book_hash: intent.policy.book_hash.clone(),
                    speaker_id: None,
                    person_id: None,
                    person_name: None,
                    selected_windows: None,
                },
                intent,
            )?;
        }
        Ok(())
    }
}
