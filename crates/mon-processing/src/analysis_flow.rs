//! Durable automatic transcription and requested speaker separation. Freezes file
//! identities and managed model selections, then hands work to the one shared
//! inference worker, which keeps recording priority and a single CLI.
use crate::storage::{
    analysis_flows::{
        plan::{saved_plan, Plan},
        regeneration::{Request, SeparationRequest},
        AnalysisFlow,
    },
    model_profiles::jobs::{Execution, Snapshot},
    JobSnapshot, MinutesJobRequest, Storage,
};
use mon_models::engine::{
    asr::AsrConfig,
    sherpa::{CaptureMode, SherpaConfig},
};
use mon_native::file_verification::{verification, Fingerprint};

const ASR_MISSING: &str = "文字起こしモデルが未導入です。設定のローカルAIでモデルを選び、ダウンロードして使用してください。保存済み音声は保持しています";
const DIARIZATION_MISSING: &str = "話者分離モデルが未導入です。設定のローカルAIでモデルを選び、ダウンロードして使用してください。保存済み音声は保持しています";

fn plan(
    profile: &str,
    whisper: Option<AsrConfig>,
    sherpa: Option<SherpaConfig>,
    whisper_managed: Option<Snapshot>,
    sherpa_managed: Option<Snapshot>,
) -> Plan {
    Plan {
        schema_version: 1,
        profile: profile.into(),
        whisper,
        sherpa,
        whisper_managed,
        sherpa_managed,
        replacement: None,
        speaker_counts: vec![],
        speaker_counts_manifest: None,
    }
}

/// 録音・取り込みの保存後と再生成の条件。話者分離のモデルは要らない。
pub fn prepare(
    storage: &Storage,
    profile: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<Plan, String> {
    let verification = verification::Scope::join_or_enter(true)?;
    let w = storage.analysis_preferences()?.payload;
    let w = match profile {
        "standard" => w.standard,
        "high_accuracy" => w.high_accuracy,
        _ => return Err("未対応の解析プロファイルです".into()),
    };
    // Empty defaults mean no model has been selected. Explain the actionable
    // prerequisite before fingerprinting paths; configured models still pass
    // all identity, file, compatibility and managed-selection verification.
    if w.executable_path.is_empty() || w.model_path.is_empty() {
        return Err(ASR_MISSING.into());
    }
    let capture = |path: &str| Fingerprint::capture_retained(std::path::Path::new(path), cancelled);
    let whisper = AsrConfig {
        executable: capture(&w.executable_path)?,
        model: capture(&w.model_path)?,
        vad_model: w.vad_model_path.as_deref().map(capture).transpose()?,
        vad_options: w.vad_options,
        threads: w.threads,
        use_gpu: w.use_gpu,
        backend: w
            .backend
            .as_ref()
            .map(|b| b.capture(cancelled))
            .transpose()?,
    };
    whisper.verify(cancelled)?;
    let managed = storage.prepare_model_selection(profile, Execution::Asr(&whisper), cancelled)?;
    verification.finish(cancelled)?;
    Ok(plan(profile, Some(whisper), None, managed, None))
}

/// 「話者分離を実行」の条件。
pub fn prepare_separation(
    storage: &Storage,
    profile: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<Plan, String> {
    let verification = verification::Scope::join_or_enter(true)?;
    let d = storage.diarization_preferences()?.payload;
    let d = match profile {
        "standard" => d.standard,
        "high_accuracy" => d.high_accuracy,
        _ => return Err("未対応の解析プロファイルです".into()),
    };
    if d.executable_path.is_empty()
        || d.segmentation_model_path.is_empty()
        || d.embedding_model_path.is_empty()
    {
        return Err(DIARIZATION_MISSING.into());
    }
    let sherpa = d.capture(CaptureMode::Retained, cancelled)?;
    sherpa.verify(cancelled)?;
    let managed =
        storage.prepare_model_selection(profile, Execution::Sherpa(&sherpa), cancelled)?;
    verification.finish(cancelled)?;
    Ok(plan(profile, None, Some(sherpa), None, managed))
}

pub fn prepare_followup(storage: &Storage) -> crate::storage::post_analysis::Prepared {
    let result = (|| {
        let preferences = storage.diarization_preferences()?.payload.standard;
        let value = serde_json::to_value(&preferences).map_err(|e| e.to_string())?;
        let execution = (|| {
            let engine = preferences
                .capture(crate::diarization::sherpa::CaptureMode::Retained, &|| false)?;
            let managed = storage.prepare_model_selection(
                "standard",
                crate::storage::model_profiles::jobs::Execution::Sherpa(&engine),
                &|| false,
            )?;
            let extractor = crate::diarization::embedding::ExtractorConfig::capture(
                &crate::diarization::known::helper_path()?,
                &engine,
            )?;
            let runtime = crate::local_engine::resident::prepare(storage.root(), "sherpa")?;
            Ok(crate::storage::post_analysis::Execution {
                engine,
                extractor,
                managed,
                runtime,
            })
        })();
        Ok::<_, String>((value, execution))
    })();
    match result {
        Ok((preferences, execution)) => crate::storage::post_analysis::Prepared {
            preferences,
            execution,
        },
        Err(error) => crate::storage::post_analysis::Prepared {
            preferences: serde_json::Value::Null,
            execution: Err(error),
        },
    }
}

pub fn regenerate(
    storage: &Storage,
    request: &Request,
    cancelled: &impl Fn() -> bool,
) -> Result<AnalysisFlow, String> {
    storage.regenerate_analysis(
        request,
        cancelled,
        || prepare(storage, "standard", cancelled),
        |phase, completed, total| {
            crate::analysis_preparation::update(
                &request.meeting_id,
                &request.operation_id,
                phase,
                completed,
                total,
            )
        },
    )
}

pub fn separate(
    storage: &Storage,
    request: &SeparationRequest,
    cancelled: &impl Fn() -> bool,
) -> Result<AnalysisFlow, String> {
    storage.separate_speakers(
        request,
        cancelled,
        || prepare_separation(storage, "standard", cancelled),
        |_, _, _| {},
    )
}

pub fn advance(
    storage: &Storage,
    cancelled: &impl Fn() -> bool,
    changed: &impl Fn(AnalysisFlow),
) -> Result<(), String> {
    for mut flow in storage.pending_analysis_flows()? {
        let _meeting_owner = match storage.begin_meeting_work(&flow.meeting_id, "job", None) {
            Ok(owner) => owner,
            Err(_) => continue,
        };
        let _verification = crate::local_engine::verification::Scope::join_or_enter(true)?;
        let _audio_verification = mon_media::audio::reuse::Scope::join_or_enter()?;
        let _preparing = (flow.stage == "pending"
            || flow.stage == "transcription" && flow.transcription_job.is_none())
        .then(|| crate::analysis_preparation::begin(&flow.meeting_id, &flow.id));
        for _ in 0..4 {
            if cancelled() {
                return Ok(());
            }
            match step(storage, &flow, cancelled) {
                Ok(Some(next)) => {
                    changed(next.clone());
                    flow = next;
                }
                Ok(None) => break,
                Err(error) => {
                    if cancelled() {
                        return Ok(());
                    }
                    let stage = if flow.plan.is_none() {
                        "configuration"
                    } else {
                        "attention"
                    };
                    let next = storage.update_analysis_flow(
                        &flow,
                        stage,
                        flow.plan.clone(),
                        flow.transcription_job.as_ref(),
                        flow.diarization_job.as_ref(),
                        Some(&error),
                    )?;
                    changed(next);
                    break;
                }
            }
        }
    }
    Ok(())
}
fn step(
    storage: &Storage,
    flow: &AnalysisFlow,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<AnalysisFlow>, String> {
    let save = |stage, plan, trans, diar| {
        storage
            .update_analysis_flow(flow, stage, plan, trans, diar, None)
            .map(Some)
    };
    if flow.stage == "pending" {
        storage.ensure_meeting_mix(&flow.meeting_id, cancelled, &|done, total| {
            crate::analysis_preparation::update(
                &flow.meeting_id,
                &flow.id,
                "mix",
                Some(done),
                Some(total),
            )
        })?;
        crate::analysis_preparation::update(&flow.meeting_id, &flow.id, "verifying", None, None);
        let plan = prepare(storage, &flow.profile, cancelled)?;
        return save(
            "transcription",
            Some(serde_json::to_value(plan).map_err(|e| e.to_string())?),
            None,
            None,
        );
    }
    let plan = saved_plan(
        flow.plan.clone().ok_or("固定条件がありません")?,
        &flow.profile,
    )?;
    match flow.stage.as_str() {
        "transcription" => {
            if let Some(job) = &flow.transcription_job {
                if matches!(job.state.as_str(), "failed" | "cancelled") {
                    return save("attention", flow.plan.clone(), Some(job), None);
                }
                if job.state == "succeeded" {
                    // Regeneration waits for the main window's edit barrier.
                    // It flushes even an open text field before the native CAS;
                    // later human edits therefore win without being discarded.
                    if plan.replacement.is_some() {
                        return Ok(None);
                    }
                    return storage
                        .complete_analysis_flow(flow, || prepare_followup(storage))
                        .map(Some);
                }
            } else {
                let operation = format!("flow:{}:transcription", flow.id);
                let job = if let Some(job) = storage.flow_job_by_operation(&operation)? {
                    job
                } else {
                    crate::transcription::enqueue_cancellable(
                        storage,
                        &flow.meeting_id,
                        &operation,
                        plan.whisper.ok_or("文字起こしの固定条件がありません")?,
                        &plan.profile,
                        cancelled,
                    )?
                };
                return save("transcription", flow.plan.clone(), Some(&job), None);
            }
        }
        "diarization" => {
            // 文字起こしのある工程は以前の版のもの。引き渡しがないか、初回の話者分離が
            // 完了しなかった場合は、話者分離を待たずに文字起こしを公開する。
            if let Some(transcription) = &flow.transcription_job {
                let stopped = flow.diarization_job.as_ref().is_none_or(|job| {
                    plan.replacement.is_none()
                        && matches!(job.state.as_str(), "failed" | "cancelled")
                });
                if stopped {
                    return save(
                        "transcription",
                        flow.plan.clone(),
                        Some(transcription),
                        None,
                    );
                }
            }
            if let Some(job) = &flow.diarization_job {
                if matches!(job.state.as_str(), "failed" | "cancelled") {
                    return save(
                        "attention",
                        flow.plan.clone(),
                        flow.transcription_job.as_ref(),
                        Some(job),
                    );
                }
                if job.state == "succeeded" {
                    // 話者分離だけの工程と再生成は、メイン画面の編集の保存を待って反映する。
                    if flow.transcription_job.is_none() || plan.replacement.is_some() {
                        return Ok(None);
                    }
                    return storage
                        .complete_analysis_flow(flow, || prepare_followup(storage))
                        .map(Some);
                }
            } else {
                let operation = format!("flow:{}:diarization", flow.id);
                let job = if let Some(job) = storage.flow_job_by_operation(&operation)? {
                    job
                } else {
                    enqueue_separation(storage, flow, plan, operation)?
                };
                return save("diarization", flow.plan.clone(), None, Some(&job));
            }
        }
        // 以前の版が話者分離を待って止めた工程は、文字起こしの完了へ戻して公開する。
        "attention" if storage.stopped_earlier_flow(&flow.meeting_id)? => {
            return save(
                "transcription",
                flow.plan.clone(),
                flow.transcription_job.as_ref(),
                None,
            );
        }
        _ => {}
    }
    Ok(None)
}

/// 現在の本文と保存済みの下書きを固定して、話者分離を登録する。
fn enqueue_separation(
    storage: &Storage,
    flow: &AnalysisFlow,
    plan: Plan,
    operation: String,
) -> Result<JobSnapshot, String> {
    let source = storage.minutes_source(&flow.meeting_id)?;
    let request = MinutesJobRequest {
        meeting_id: flow.meeting_id.clone(),
        operation_id: operation,
        expected_analysis_id: source.current_id.ok_or("文字起こしがありません")?,
        expected_content_hash: source.content_hash.ok_or("文字起こしがありません")?,
        expected_meeting_lock_version: source.meeting_lock_version,
        expected_draft: source.draft,
    };
    let input = storage.recorded_analysis_input(&flow.meeting_id)?.0;
    if plan
        .speaker_counts_manifest
        .as_ref()
        .is_some_and(|hash| hash != &input.manifest_hash)
        || plan
            .speaker_counts
            .iter()
            .any(|count| !input.tracks.iter().any(|t| t.id == count.track_id))
    {
        return Err("話者数を指定した後に保存音声が変わりました。実行し直してください".into());
    }
    let tracks = input
        .tracks
        .iter()
        .map(|t| crate::diarization::TrackSettings {
            track_id: t.id.clone(),
            num_speakers: plan
                .speaker_counts
                .iter()
                .find(|count| count.track_id == t.id)
                .and_then(|count| count.num_speakers),
        })
        .collect();
    crate::diarization::enqueue_source(
        storage,
        request,
        plan.sherpa.ok_or("話者分離の固定条件がありません")?,
        &plan.profile,
        tracks,
        None,
    )
}

// Private-data verification must never advance another meeting's pending work.
#[cfg(any(test, feature = "test-support"))]
pub fn advance_selected_for_test(storage: &Storage, meeting: &str) -> Result<AnalysisFlow, String> {
    let mut flow = storage
        .analysis_flow(meeting)?
        .ok_or("対象の解析工程がありません")?;
    for _ in 0..4 {
        match step(storage, &flow, &|| false)? {
            Some(next) => flow = next,
            None => break,
        }
    }
    Ok(flow)
}
