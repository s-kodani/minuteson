//! version 4 の文字起こし計画、チェックポイント、窓処理。

use super::asr::AsrConfig;
#[cfg(any(test, feature = "test-support"))]
use super::vad;
use super::{asr, input, ProcessingError};
use crate::job_context::JobContext;
use crate::storage::model_profiles::jobs::{self as managed, Execution};
use crate::storage::KnownInput;
use crate::storage::{
    AnalysisInput, JobKind, JobSnapshot, JobSpec, RecordedAudioPlan, Storage, UtteranceInput,
};
use serde::{Deserialize, Serialize};

fn check_source(context: &JobContext<'_>, p: &Parameters) -> Result<(), String> {
    let current = context.audio().recorded_input()?;
    if current != (p.source.clone(), p.known_input.clone()) {
        return Err("固定した録音入力・欠損・時刻補正が変更されています".into());
    }
    Ok(())
}

fn verify_sources(
    context: &JobContext<'_>,
    p: &Parameters,
    cancelled: &impl Fn() -> bool,
) -> Result<RecordedAudioPlan, String> {
    check_source(context, p)?;
    // Keep this proof in the attempt's scope, from checkpoint validation
    // through worker input preparation and the final physical verification.
    let plan = context.audio().verify_retained(cancelled)?;
    if plan != p.source {
        return Err("固定した会議音声が変更されています".into());
    }
    context.audio().prepare_track(&plan.tracks[0], cancelled)?;
    check_source(context, p)?;
    Ok(plan)
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StartRequest {
    pub meeting_id: String,
    pub operation_id: String,
    pub executable_path: std::path::PathBuf,
    pub model_path: std::path::PathBuf,
    pub vad_model_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub vad_options: Option<vad::VadOptions>,
    #[serde(default)]
    pub backend: Option<asr::BackendPreferences>,
    pub threads: u32,
    pub use_gpu: bool,
    pub profile: String,
}

#[cfg(any(test, feature = "test-support"))]
impl StartRequest {
    pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
        let capture = |path: &std::path::Path| {
            crate::local_engine::Fingerprint::capture(path, &crate::test_support::never_cancelled)
        };
        let engine = AsrConfig {
            backend: self
                .backend
                .map(|backend| {
                    Ok::<_, String>(asr::BackendBinding {
                        id: backend.id,
                        files: backend
                            .files
                            .into_iter()
                            .map(|(slot, path)| Ok((slot, capture(std::path::Path::new(&path))?)))
                            .collect::<Result<_, String>>()?,
                    })
                })
                .transpose()?,
            executable: (!self.executable_path.as_os_str().is_empty())
                .then(|| {
                    crate::local_engine::Fingerprint::capture(
                        &self.executable_path,
                        &crate::test_support::never_cancelled,
                    )
                })
                .transpose()?,
            model: crate::local_engine::Fingerprint::capture(
                &self.model_path,
                &crate::test_support::never_cancelled,
            )?,
            vad_model: self
                .vad_model_path
                .map(|path| {
                    crate::local_engine::Fingerprint::capture(
                        &path,
                        &crate::test_support::never_cancelled,
                    )
                })
                .transpose()?,
            vad_options: self.vad_options,
            threads: self.threads,
            use_gpu: self.use_gpu,
        };
        enqueue(
            storage,
            &self.meeting_id,
            &self.operation_id,
            engine,
            &self.profile,
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RetryRequest {
    pub meeting_id: String,
    pub job_id: String,
    pub operation_id: String,
    pub expected_spec_hash: String,
}

#[cfg(any(test, feature = "test-support"))]
impl RetryRequest {
    pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
        let original = storage.get_job(&self.job_id)?;
        if original.meeting_id != self.meeting_id || original.spec_hash != self.expected_spec_hash {
            return Err("確認した再試行対象と会議・固定条件が一致しません".into());
        }
        if original.kind != "transcription"
            || !matches!(original.state.as_str(), "failed" | "cancelled")
        {
            return Err("失敗・取消済みの文字起こしだけ再試行できます".into());
        }
        if original.attempt >= 1000 {
            return Err("再試行は1000回以内です。新しい解析として開始してください".into());
        }
        let (spec, checkpoint) = storage.fixed_job_input(&original.id)?;
        retry_preflight(
            storage,
            &original,
            &spec,
            checkpoint.as_ref(),
            &crate::test_support::never_cancelled,
        )?;
        storage.enqueue_retry_job(&original, &spec, checkpoint.as_ref(), &self.operation_id)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn retry_preflight(
    storage: &Storage,
    original: &JobSnapshot,
    spec: &JobSpec,
    checkpoint: Option<&serde_json::Value>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let context = JobContext::for_test(storage, &original.id, cancelled, &|_| {})?;
    let parameters = decode_parameters(spec)?;
    let optimization =
        crate::processing_optimization::Scope::enter(parameters.optimization_version)?;
    let decoded = checked_checkpoint(original, checkpoint.cloned())?;
    let runtime = parameters.engine.clone();
    runtime.verify(cancelled)?;
    managed::verify(
        &spec.profile_snapshot,
        Execution::Asr(&parameters.engine),
        cancelled,
    )?;
    check_source(&context, &parameters)?;
    context
        .artifacts()
        .verify(&parameters.source.manifest_asset_id, &spec.input_hash)?;
    let verified_audio = verify_sources(&context, &parameters, cancelled)?;
    verify_saved_outputs(
        &context,
        &parameters,
        &verified_audio,
        &decoded.outputs,
        cancelled,
    )?;
    if cancelled() {
        return Err("文字起こし再試行の照合を中断しました".into());
    }
    runtime.verify(cancelled)?;
    managed::verify(
        &spec.profile_snapshot,
        Execution::Asr(&parameters.engine),
        cancelled,
    )?;
    optimization.finish(cancelled)
}

fn verify_saved_outputs(
    context: &JobContext<'_>,
    parameters: &Parameters,
    verified_audio: &RecordedAudioPlan,
    outputs: &[UnitOutput],
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let chunk = &verified_audio.tracks[0].chunks[0];
    for output in outputs {
        if cancelled() {
            return Err("文字起こしの再開情報の照合を中断しました".into());
        }
        if chunk.asset_id != output.wav_asset_id || chunk.hash != output.wav_hash {
            return Err("完了解析の音声参照が一致しません".into());
        }
        let unit = parameters
            .units
            .get(output.index)
            .ok_or("再試行区間が範囲外です")?;
        let rate = parameters.source.tracks[unit.track_index].sample_rate;
        let duration = ((unit.window_end - unit.window_first) * 1_000_000 / u64::from(rate)) as i64;
        saved_output(context, parameters, output, duration)?;
    }
    Ok(())
}

// Frozen per job so old checkpoints keep their original decoding settings.
// Whisper's policies are gone with Whisper, and a job that saved one is
// rejected before it is read any further.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RecognitionPolicy {
    AdapterV1,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Parameters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    optimization_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resident_runtime: Option<crate::local_engine::resident::Snapshot>,
    schema_version: u32,
    source: RecordedAudioPlan,
    engine: AsrConfig,
    units: Vec<Unit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known_input: Option<KnownInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recognition_policy: Option<RecognitionPolicy>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Unit {
    track_index: usize,
    core_first: u64,
    core_end: u64,
    window_first: u64,
    window_end: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_index: Option<usize>,
}

impl Unit {
    fn utterance(
        &self,
        segment: asr::Segment,
        sample_rate: u64,
        track_id: &str,
        origin: i64,
        known_end: i64,
    ) -> Option<UtteranceInput> {
        let window_start = self.window_first * 1_000_000 / sample_rate;
        let midpoint = (segment.start_us as u64 + segment.end_us as u64) / 2 + window_start;
        let core_first = self.core_first * 1_000_000 / sample_rate;
        let core_end = self.core_end * 1_000_000 / sample_rate;
        // 文脈を含む認識窓から、担当範囲に中点が入る発言区間を採用する。
        if midpoint < core_first || midpoint >= core_end {
            return None;
        }
        Some(UtteranceInput {
            track_id: track_id.to_owned(),
            start_us: origin + window_start as i64 + segment.start_us,
            end_us: (origin + window_start as i64 + segment.end_us).min(known_end),
            text: segment.text,
            speaker_keys: vec![],
            confidence: None,
            char_times: None,
        })
    }
}

#[derive(Default, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Checkpoint {
    outputs: Vec<UnitOutput>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct UnitOutput {
    index: usize,
    wav_asset_id: String,
    wav_hash: String,
    json_asset_id: String,
    json_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recognition: Option<RecognitionAudit>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RecognitionAudit {
    mode: RecognitionMode,
    reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected: Option<ResultReference>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum RecognitionMode {
    Unhinted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ResultReference {
    json_asset_id: String,
    json_hash: String,
}

fn checked_output(
    parameters: &Parameters,
    output: &UnitOutput,
    bytes: &[u8],
    duration: i64,
) -> Result<Vec<asr::Segment>, String> {
    if output
        .recognition
        .as_ref()
        .is_none_or(|a| a.rejected.is_some() || !a.reasons.is_empty())
    {
        return Err("ASR採用記録が不正です".into());
    }
    asr::adapter(&parameters.engine)?.parse_result(bytes, &parameters.engine, duration)
}

fn saved_output(
    context: &JobContext<'_>,
    p: &Parameters,
    output: &UnitOutput,
    duration: i64,
) -> Result<Vec<asr::Segment>, String> {
    let bytes = context
        .artifacts()
        .read_analysis(&output.json_asset_id, &output.json_hash)?;
    checked_output(p, output, &bytes, duration)
}

fn decode_parameters(spec: &JobSpec) -> Result<Parameters, String> {
    let value = crate::storage::schema_43::transcription_parameters(&spec.parameters)?;
    // Whisper's settings have no backend. Jobs that it started cannot run again.
    if value.pointer("/engine/backend").is_none() {
        return Err(mon_models::engine::resident::MISSING_RUNTIME.into());
    }
    let parameters: Parameters = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let runtime = parameters
        .resident_runtime
        .as_ref()
        .ok_or(mon_models::engine::resident::MISSING_RUNTIME)?;
    runtime.accepts(
        asr::adapter(&parameters.engine)?
            .descriptor()
            .worker
            .request(),
    )?;
    if parameters.optimization_version != Some(crate::current_formats::OPTIMIZATION)
        || parameters.recognition_policy != Some(RecognitionPolicy::AdapterV1)
        || spec.kind != JobKind::Transcription
        || parameters.schema_version != crate::current_formats::TRANSCRIPTION
        || parameters.known_input.is_none()
        || spec.input_hash != parameters.source.manifest_hash
        || spec.total_units != Some(parameters.units.len() as i64)
        || parameters.units != planned_units(&parameters.source, parameters.known_input.as_ref())?
    {
        return Err("解析ジョブの入力計画が不正です".into());
    }
    managed::validate(&spec.profile_snapshot, Execution::Asr(&parameters.engine))?;
    Ok(parameters)
}

fn checked_checkpoint(
    job: &JobSnapshot,
    checkpoint: Option<serde_json::Value>,
) -> Result<Checkpoint, String> {
    let checkpoint: Checkpoint = checkpoint
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    if checkpoint.outputs.len() as i64 != job.completed_units
        || checkpoint
            .outputs
            .iter()
            .enumerate()
            .any(|(index, output)| output.index != index)
    {
        return Err("完了区間と再開情報が一致しません".into());
    }
    Ok(checkpoint)
}

fn units(source: &RecordedAudioPlan) -> Result<Vec<Unit>, String> {
    let mut units = Vec::new();
    for (track_index, track) in source.tracks.iter().enumerate() {
        let frames = track.total_frames()?;
        let rate = u64::from(track.sample_rate);
        if !(8_000..=384_000).contains(&rate)
            || !(1..=8).contains(&track.channels)
            || frames == 0
            || frames / rate > 7 * 24 * 3600
        {
            return Err("解析入力の形式・長さが範囲外です".into());
        }
        let mut first = 0;
        while first < frames {
            let end = (first + rate * 120).min(frames);
            units.push(Unit {
                track_index,
                core_first: first,
                core_end: end,
                window_first: first.saturating_sub(rate * 2),
                window_end: (end + rate * 2).min(frames),
                run_index: None,
            });
            first = end;
        }
    }
    Ok(units)
}

fn planned_units(
    source: &RecordedAudioPlan,
    known: Option<&KnownInput>,
) -> Result<Vec<Unit>, String> {
    let Some(known) = known else {
        return units(source);
    };
    known.validate(source)?;
    let mut units = Vec::new();
    for (run_index, run) in known.runs.iter().enumerate() {
        let rate = u64::from(source.tracks[run.track_index].sample_rate);
        let frames = run.end_frame - run.first_frame;
        let mut first = 0;
        while first < frames {
            let end = (first + rate * 120).min(frames);
            units.push(Unit {
                track_index: run.track_index,
                core_first: first,
                core_end: end,
                window_first: first.saturating_sub(rate * 2),
                window_end: (end + rate * 2).min(frames),
                run_index: Some(run_index),
            });
            first = end;
        }
    }
    Ok(units)
}

#[cfg(any(test, feature = "test-support"))]
pub fn enqueue(
    storage: &Storage,
    meeting_id: &str,
    operation_id: &str,
    engine: AsrConfig,
    profile: &str,
) -> Result<JobSnapshot, String> {
    enqueue_cancellable(storage, meeting_id, operation_id, engine, profile, &|| {
        false
    })
}

pub fn enqueue_cancellable(
    storage: &Storage,
    meeting_id: &str,
    operation_id: &str,
    engine: AsrConfig,
    profile: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<JobSnapshot, String> {
    storage.require_model_storage()?;
    let verification = crate::local_engine::verification::Scope::join_or_enter(true)?;
    let audio_verification = mon_media::audio::reuse::Scope::join_or_enter()?;
    if !matches!(profile, "standard" | "high_accuracy") {
        return Err("解析プロファイルが不正です".into());
    }
    if let Err(error) = engine.verify(cancelled) {
        if mon_models::engine::asr::BuiltIn::for_config(&engine).is_ok()
            && engine.vad_options.unwrap_or_default().enabled
            && engine
                .vad_model
                .as_ref()
                .is_some_and(|model| model.verify(&|| false).is_err())
        {
            return Err(format!(
                "Silero VAD を確認できません。{} のモデルを準備し直してください（{error}）",
                super::reazon_continuous::model_name(&engine)
            ));
        }
        return Err(error);
    }
    let selected =
        storage.job_model_selection(meeting_id, operation_id, profile, Execution::Asr(&engine))?;
    storage.ensure_meeting_mix(meeting_id, cancelled, &|_, _| {})?;
    let (source, known_input) = storage.recorded_analysis_input(meeting_id)?;
    if source.tracks.len() != 1 || source.tracks[0].kind != "processed" {
        return Err("共通会議音声が必要です".into());
    }
    storage.verify_meeting_asset(meeting_id, &source.manifest_asset_id, &source.manifest_hash)?;
    let resident_runtime = crate::local_engine::resident::prepare_job(
        storage,
        meeting_id,
        operation_id,
        asr::adapter(&engine)?.descriptor().worker,
    )?;
    let optimization_version =
        storage.optimization_version_for_operation(meeting_id, operation_id)?;
    audio_verification.verify()?;
    verification.finish(cancelled)?;
    let descriptor = asr::adapter(&engine)?.descriptor();
    let replay = storage
        .list_jobs(meeting_id)?
        .into_iter()
        .find(|job| job.operation_id == operation_id);
    let existing = replay
        .as_ref()
        .map(|job| storage.fixed_job_input(&job.id))
        .transpose()?;
    if existing.as_ref().is_some_and(|(spec, _)| {
        crate::current_formats::continuous_transcription(&spec.parameters)
            == Some(super::continuous::Mode::WhisperWholeInput)
    }) {
        return Err(mon_models::engine::resident::MISSING_RUNTIME.into());
    }
    let continuous = existing.as_ref().map_or_else(
        || {
            resident_runtime.as_ref().is_some_and(|runtime| {
                super::reazon_continuous::certified(&engine, runtime, selected.as_ref())
            })
        },
        |(spec, _)| {
            crate::current_formats::continuous_transcription(&spec.parameters)
                == Some(super::continuous::Mode::ReazonSpeechContinuousVad)
        },
    );
    let profile_snapshot = managed::attach(
        serde_json::json!({"profile":profile,"engine":asr::engine(&engine),"backendId":descriptor.id,"adapterRevision":descriptor.revision,"modelSha256":engine.model.sha256,"qualityStatus":"unverified"}),
        selected,
    )?;
    if continuous {
        let input_hash = source.manifest_hash.clone();
        let parameters = super::reazon_continuous::parameters(
            source,
            known_input.ok_or("連続 VAD の保存区間がありません")?,
            engine,
            resident_runtime.ok_or("連続 VAD のワーカーがありません")?,
            optimization_version,
        )?;
        return storage.enqueue_job(JobSpec {
            meeting_id: meeting_id.into(),
            kind: JobKind::Transcription,
            operation_id: operation_id.into(),
            input_analysis_id: None,
            input_hash,
            profile_snapshot,
            parameters,
            total_units: None,
        });
    }
    if cancelled() {
        return Err("文字起こしの準備を中断しました".into());
    }
    let units = planned_units(&source, known_input.as_ref())?;
    let total = units.len() as i64;
    let fallback = existing
        .is_none()
        .then(|| fallback_detail(&engine, resident_runtime.as_ref()));
    let parameters = Parameters {
        optimization_version,
        resident_runtime,
        schema_version: crate::current_formats::TRANSCRIPTION,
        source,
        engine,
        units,
        known_input,
        recognition_policy: Some(RecognitionPolicy::AdapterV1),
    };
    let job = storage.enqueue_job(JobSpec {
        meeting_id: meeting_id.into(),
        kind: JobKind::Transcription,
        operation_id: operation_id.into(),
        input_analysis_id: None,
        input_hash: parameters.source.manifest_hash.clone(),
        profile_snapshot,
        parameters: serde_json::to_value(parameters).map_err(|e| e.to_string())?,
        total_units: Some(total),
    })?;
    // 保存した方式で再開する処理は、切り替えではないので残さない。
    if let Some(detail) = fallback {
        crate::internal_logs::detail(
            crate::internal_logs::Context {
                category: "transcription".into(),
                meeting_id: Some(job.meeting_id.clone()),
                job_id: Some(job.id.clone()),
                operation_id: Some(job.operation_id.clone()),
            },
            "windowed_fallback",
            // 確認済みでない FP32 のモデルでは、この方式が正しい動きなので、警告にはしない。
            "info",
            std::time::Duration::ZERO,
            &detail,
        );
    }
    Ok(job)
}

/// 連続 VAD を使わない理由を、部品の照合に使う値だけで表す。パスは含めない。
fn fallback_detail(
    engine: &AsrConfig,
    runtime: Option<&crate::local_engine::resident::Snapshot>,
) -> String {
    serde_json::json!({
        "event": "文字起こしを以前の方式（120秒ごと）で開始",
        "reason": "モデル・ライブラリ・ワーカーが、連続 VAD を確認した組み合わせと一致しません",
        "backendId": engine.backend.as_ref().map(|backend| &backend.id),
        "modelSha256": engine.model.sha256,
        "workerSha256": runtime.map(|runtime| &runtime.sha256),
        "workerContinuousVad": runtime.is_some_and(|runtime| runtime.continuous_vad),
    })
    .to_string()
}

pub(super) fn run(
    context: &JobContext<'_>,
    spec: JobSpec,
    checkpoint: Option<serde_json::Value>,
) -> Result<Option<String>, ProcessingError> {
    let parameters = decode_parameters(&spec)?;
    let optimization =
        crate::processing_optimization::Scope::enter(parameters.optimization_version)?;
    let _resident = context.enter_resident_runtime(parameters.resident_runtime.as_ref())?;
    let job = context.snapshot()?;
    let transient_progress = context.progress_scope();
    context.emit_job(
        transient_progress.update(crate::storage::ExecutionProgress {
            phase: "preparing".into(),
            completed: 0,
            total: 1,
            phase_completed: 0,
            phase_total: 0,
        })?,
    );
    let mut checkpoint = checked_checkpoint(&job, checkpoint)?;
    // Check immediately at unit boundaries and keep the durable commit guards.
    let cancellation = context.cancellation();
    let cancelled = || cancellation.requested();
    let attempt = (|| {
        let runtime = parameters.engine.clone();
        runtime.verify(&cancelled)?;
        managed::verify(
            &spec.profile_snapshot,
            Execution::Asr(&parameters.engine),
            &cancelled,
        )?;
        check_source(context, &parameters)?;
        context
            .artifacts()
            .verify(&parameters.source.manifest_asset_id, &spec.input_hash)?;
        let verified_audio = verify_sources(context, &parameters, &cancelled)?;
        verify_saved_outputs(
            context,
            &parameters,
            &verified_audio,
            &checkpoint.outputs,
            &cancelled,
        )?;
        for index in checkpoint.outputs.len()..parameters.units.len() {
            transient_progress.clear();
            if cancellation.requested_now() {
                return Ok(None);
            }
            let unit = &parameters.units[index];
            let directory = context.artifacts().unit_directory(index)?;
            let track = &parameters.source.tracks[unit.track_index];
            let wav = &track.chunks[0];
            let path = context.audio().mix_path(track)?;
            let input = input::Input::new(&path, unit.window_first, unit.window_end, &cancelled)?;
            if input.proof.path != path
                || input.proof.sha256 != wav.hash
                || input.proof.size != wav.size as u64
            {
                return Err("文字起こしに使う会議音声が固定した入力と一致しません".into());
            }
            input.write(&directory)?;
            let duration = ((unit.window_end - unit.window_first) * 1_000_000 / 16000) as i64;
            managed::verify(
                &spec.profile_snapshot,
                Execution::Asr(&parameters.engine),
                &cancelled,
            )?;
            let first_native_unit =
                index == checkpoint.outputs.len() && index == job.completed_units as usize;
            let loading = std::cell::Cell::new(first_native_unit);
            if first_native_unit {
                context.emit_job(
                    transient_progress.update(crate::storage::ExecutionProgress {
                        phase: "loading".into(),
                        completed: 0,
                        total: 1,
                        phase_completed: 0,
                        phase_total: 0,
                    })?,
                );
            }
            let observed_cancelled = || {
                if loading.get() {
                    use std::io::Read;
                    let ready = std::fs::File::open(directory.join("stderr.log"))
                        .ok()
                        .is_some_and(|file| {
                            let mut log = String::new();
                            file.take(65536).read_to_string(&mut log).is_ok()
                                && log.contains(&format!(
                                    "mon_model_load: {}=1",
                                    asr::adapter(&runtime)
                                        .map(|a| a.descriptor().worker.id())
                                        .unwrap_or("unknown")
                                ))
                        });
                    if ready {
                        loading.set(false);
                        transient_progress.clear();
                        if let Ok(snapshot) = context.snapshot() {
                            context.emit_job(snapshot);
                        }
                    }
                }
                cancelled()
            };
            let selected = match asr::adapter(&runtime)?.recognize(
                &runtime,
                &directory,
                duration,
                &observed_cancelled,
            )? {
                Some(_) => directory.join("result.json"),
                None => return Ok(None),
            };
            transient_progress.clear();
            if cancellation.requested_now() {
                return Ok(None);
            }
            managed::verify(
                &spec.profile_snapshot,
                Execution::Asr(&parameters.engine),
                &cancelled,
            )?;
            let json = context
                .artifacts()
                .register(&selected, "application/json")?;
            let recognition = parameters
                .recognition_policy
                .is_some()
                .then(|| RecognitionAudit {
                    mode: RecognitionMode::Unhinted,
                    reasons: Vec::new(),
                    rejected: None,
                });
            checkpoint.outputs.push(UnitOutput {
                index,
                wav_asset_id: wav.asset_id.clone(),
                wav_hash: wav.hash.clone(),
                json_asset_id: json.id,
                json_hash: json.content_hash,
                recognition,
            });
            let saved = context.checkpoint(
                index as i64,
                index as i64 + 1,
                serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?,
            );
            let snapshot = match saved {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    checkpoint.outputs.pop();
                    return Err(error.into());
                }
            };
            let paused = snapshot.state == "paused";
            context.emit_job(snapshot);
            if paused {
                return Ok(None);
            }
        }
        transient_progress.clear();
        runtime.verify(&cancelled)?;
        check_source(context, &parameters)?;
        optimization.finish(&cancelled)?;
        let mut utterances = Vec::new();
        managed::verify(
            &spec.profile_snapshot,
            Execution::Asr(&parameters.engine),
            &cancelled,
        )?;
        for output in &checkpoint.outputs {
            if cancelled() {
                return Ok(None);
            }
            let unit = &parameters.units[output.index];
            let track = &parameters.source.tracks[unit.track_index];
            let run = unit
                .run_index
                .map(|index| &parameters.known_input.as_ref().unwrap().runs[index]);
            let origin = run.map_or(track.start_us, |run| {
                (run.first_frame * 1_000_000 / u64::from(track.sample_rate)) as i64
            });
            let known_end = run.map_or(track.end_us, |run| run.end_us);
            let duration = ((unit.window_end - unit.window_first) * 1_000_000
                / u64::from(track.sample_rate)) as i64;
            let segments = saved_output(context, &parameters, output, duration)?;
            for segment in segments {
                if let Some(utterance) = unit.utterance(
                    segment,
                    u64::from(track.sample_rate),
                    &track.id,
                    origin,
                    known_end,
                ) {
                    utterances.push(utterance);
                }
            }
        }
        utterances.sort_by(|left, right| {
            (left.start_us, &left.track_id, left.end_us).cmp(&(
                right.start_us,
                &right.track_id,
                right.end_us,
            ))
        });
        check_source(context, &parameters)?;
        let mut config = serde_json::json!({"jobId":context.job_id(),"specHash":job.spec_hash,"retryOfJobId":job.retry_of_job_id,"attempt":job.attempt,"diarization":"pending","timelineAlignment":"unverified","chunkSeconds":120,"contextSeconds":2,"ownership":"segment_midpoint"});
        config["transcriptionMode"] = serde_json::json!("windowed_v4");
        config["reviewRanges"] = serde_json::json!([]);
        config["completionStatus"] = serde_json::json!("complete");
        if let Some(policy) = parameters.recognition_policy {
            config["recognitionPolicy"] =
                serde_json::to_value(policy).map_err(|e| e.to_string())?;
        }
        if parameters.recognition_policy.is_some() {
            config["recognitionAudit"] = serde_json::json!(checkpoint.outputs.iter().map(|o| serde_json::json!({"index":o.index,"mode":o.recognition.as_ref().map(|a|a.mode),"reasons":o.recognition.as_ref().map(|a|&a.reasons)})).collect::<Vec<_>>());
        }
        if let Some(known) = &parameters.known_input {
            config["audioCoverage"] = serde_json::json!({"mode":"known_runs","runCount":known.runs.len(),"missingRangeCount":known.gaps.iter().filter(|gap|!gap.recovered).count(),"timeBase":"meeting"});
        }
        if cancellation.requested_now() {
            return Ok(None);
        }
        let candidate = context.transcription_result().finish(
            checkpoint.outputs.len() as i64,
            AnalysisInput {
                audio_manifest_hash: spec.input_hash.clone(),
                profile_snapshot: spec.profile_snapshot.clone(),
                config,
                speakers: vec![],
                segments: vec![],
                utterances,
            },
        )?;
        context.emit_job(context.snapshot()?);
        Ok(Some(candidate))
    })();
    if cancellation.requested_now() {
        let job = context.snapshot()?;
        if job.state == "running" && context.stopping() {
            context.request_exit_pause()?;
        }
        if context.snapshot()?.state == "pausing" {
            context.emit_job(context.checkpoint(
                checkpoint.outputs.len() as i64,
                checkpoint.outputs.len() as i64,
                serde_json::to_value(checkpoint).map_err(|e| e.to_string())?,
            )?);
        }
        // Success is terminal; cancellation becoming true after publication is
        // not an unfinished unit and must not convert success to a pause.
        if let Ok(Some(candidate)) = attempt {
            return Ok(Some(candidate));
        }
        return Ok(None);
    }
    attempt
}

#[cfg(test)]
#[path = "boundary_tests.rs"]
mod boundary_tests;

#[cfg(test)]
mod fallback_log_tests {
    use super::*;
    use crate::internal_logs;

    #[test]
    fn a_new_job_on_the_older_method_is_logged_once_without_paths() {
        let logs_root = tempfile::tempdir().unwrap();
        let logs = internal_logs::initialize(Ok(logs_root.path().into()));
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (storage, meeting, engine) =
            crate::storage::test_support::transcription::pending_fixture(&root, 4);
        crate::storage::test_support::diarization::publish_single_wav(&storage, &meeting).unwrap();
        let start = || enqueue(&storage, &meeting, "fallback", engine.clone(), "standard").unwrap();
        let job = start();
        // 応答を失った登録は、保存した方式のまま同じ処理を返す。
        assert_eq!(start().id, job.id);
        logs.flush();
        let page = logs
            .query(internal_logs::Query {
                filter: internal_logs::Filter {
                    category: Some("transcription".into()),
                    related_id: Some(job.id.clone()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        let entries: Vec<_> = page
            .entries
            .iter()
            .filter(|entry| entry.state == "windowed_fallback")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].level, "info");
        assert!(entries[0].message.contains(&engine.model.sha256));
        assert!(!entries[0].message.contains(root.to_str().unwrap()));
        assert!(!entries[0].message.contains("model.bin"));
    }
}
