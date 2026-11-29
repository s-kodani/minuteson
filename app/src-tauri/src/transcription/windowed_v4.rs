//! version 4 の文字起こし計画、チェックポイント、窓処理。

use super::asr::AsrConfig;
use super::recovery::ReviewRange;
#[cfg(test)]
use super::vad;
use super::{
    asr, guard, input, recovery, transducer, whisper, windows_acceleration, ProcessingError,
};
use crate::analysis_worker::job_context::JobContext;
use crate::storage::model_profiles::jobs::{self as managed, Execution};
use crate::storage::KnownInput;
use crate::storage::{
    AnalysisInput, JobKind, JobSnapshot, JobSpec, RecordedAudioPlan, Storage, UtteranceInput,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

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

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct StartRequest {
    pub meeting_id: String,
    pub operation_id: String,
    pub executable_path: std::path::PathBuf,
    pub model_path: std::path::PathBuf,
    pub vad_model_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub vad_options: Option<vad::VadOptions>,
    pub threads: u32,
    pub use_gpu: bool,
    pub profile: String,
    pub prompt: String,
    #[serde(default)]
    pub expected_vocabulary: Option<crate::storage::VocabularyStamp>,
}

#[cfg(test)]
impl StartRequest {
    pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
        let engine = AsrConfig {
            backend: None,
            executable: whisper::Fingerprint::capture(
                &self.executable_path,
                &crate::test_support::never_cancelled,
            )?,
            model: whisper::Fingerprint::capture(
                &self.model_path,
                &crate::test_support::never_cancelled,
            )?,
            vad_model: self
                .vad_model_path
                .map(|path| {
                    whisper::Fingerprint::capture(&path, &crate::test_support::never_cancelled)
                })
                .transpose()?,
            vad_options: self.vad_options,
            threads: self.threads,
            use_gpu: self.use_gpu,
            prompt: self.prompt,
        };
        enqueue_with_stamp(
            storage,
            &self.meeting_id,
            &self.operation_id,
            engine,
            &self.profile,
            self.expected_vocabulary,
        )
    }
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct RetryRequest {
    pub meeting_id: String,
    pub job_id: String,
    pub operation_id: String,
    pub expected_spec_hash: String,
}

#[cfg(test)]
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

#[cfg(test)]
pub(crate) fn retry_preflight(
    storage: &Storage,
    original: &JobSnapshot,
    spec: &JobSpec,
    checkpoint: Option<&serde_json::Value>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let context = JobContext::for_test(storage, &original.id, cancelled, &|_| {})?;
    let parameters = checked_parameters(&context, spec)?;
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
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RecognitionPolicy {
    GuardedVocabularyV2,
    AdaptiveRecoveryV3,
    AdapterV1,
}

// Frozen for new jobs only. `use_gpu` requests the engine's GPU backend; when
// no device exists whisper.cpp selects CPU. It is not evidence of GPU use.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum AccelerationPolicy {
    AutoMetalV1,
    AutoVulkanV1,
}

impl AccelerationPolicy {
    fn configure(self, engine: &mut AsrConfig) {
        if self == Self::AutoMetalV1 && cfg!(target_os = "macos") {
            engine.use_gpu = true;
        }
    }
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
    vocabulary: Option<crate::storage::VocabularySnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known_input: Option<KnownInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recognition_policy: Option<RecognitionPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acceleration_policy: Option<AccelerationPolicy>,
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
        })
    }
}

#[derive(Default, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Checkpoint {
    outputs: Vec<UnitOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acceleration: Option<windows_acceleration::Resolved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_recovery: Option<PendingRecovery>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PendingRecovery {
    index: usize,
    reference: ResultReference,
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
    reasons: Vec<guard::Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected: Option<ResultReference>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum RecognitionMode {
    Hinted,
    Unhinted,
    Fallback,
    Recovered,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ResultReference {
    json_asset_id: String,
    json_hash: String,
}

pub(super) type SavedRecognition = (Vec<whisper::Segment>, Vec<mon_contracts::IgnoredHotword>);

pub(super) fn collect_ignored_hotwords(
    aggregate: &mut Option<
        std::collections::BTreeMap<String, mon_contracts::HotwordRejectionReason>,
    >,
    exclusions: Vec<mon_contracts::IgnoredHotword>,
) {
    use mon_contracts::HotwordRejectionReason::Unknown;
    let Some(terms) = aggregate else { return };
    for exclusion in exclusions {
        let reason = terms.entry(exclusion.term).or_insert(Unknown);
        if *reason == Unknown {
            *reason = exclusion.reason;
        }
        if terms.len() > transducer::MAX_IGNORED_HOTWORDS {
            crate::internal_logs::report_error(
                "transcription",
                &format!("除外用語の記録を破棄しました（{}件以上）", terms.len()),
            );
            *aggregate = None;
            break;
        }
    }
}

fn checked_output(
    parameters: &Parameters,
    output: &UnitOutput,
    bytes: &[u8],
    rejected: Option<&[u8]>,
    duration: i64,
) -> Result<SavedRecognition, String> {
    if parameters.recognition_policy == Some(RecognitionPolicy::AdapterV1) {
        if rejected.is_some()
            || output
                .recognition
                .as_ref()
                .is_none_or(|a| a.rejected.is_some() || !a.reasons.is_empty())
        {
            return Err("ASR採用記録が不正です".into());
        }
        return asr::adapter(&parameters.engine)?.parse_saved_result(
            bytes,
            &parameters.engine,
            duration,
        );
    }
    if parameters.recognition_policy == Some(RecognitionPolicy::AdaptiveRecoveryV3)
        && output
            .recognition
            .as_ref()
            .is_some_and(|a| a.mode == RecognitionMode::Recovered)
    {
        let unit = parameters
            .units
            .get(output.index)
            .ok_or("再認識の処理単位がありません")?;
        let rate = u64::from(parameters.source.tracks[unit.track_index].sample_rate);
        let first = (unit.core_first - unit.window_first) * 16_000 / rate;
        let end = (unit.core_end - unit.window_first) * 16_000 / rate;
        if rejected.is_some()
            || output
                .recognition
                .as_ref()
                .is_some_and(|a| a.rejected.is_some() || !a.reasons.is_empty())
        {
            return Err("再認識の採用記録が不正です".into());
        }
        return recovery::checked(bytes, &parameters.engine.model.path, duration, first, end)
            .map(|v| (v.0, Vec::new()));
    }
    let segments = whisper::parse_output(bytes, &parameters.engine.model.path, duration)?;
    if parameters.recognition_policy.is_none() {
        if output.recognition.is_some() {
            return Err("旧認識方式に新しい採用記録があります".into());
        }
        return Ok((segments, Vec::new()));
    }
    let audit = output
        .recognition
        .as_ref()
        .ok_or("認識結果の採用記録がありません")?;
    let hinted = !parameters.engine.prompt.is_empty();
    let problems = if audit.mode == RecognitionMode::Hinted {
        guard::hinted_reasons(&segments, parameters.vocabulary.as_ref())
    } else {
        guard::reasons(&segments, None)
    };
    if !problems.is_empty() {
        return Err("保存した認識結果に混入・反復があります".into());
    }
    match audit.mode {
        RecognitionMode::Fallback if hinted => {
            let original = whisper::parse_output(
                rejected.ok_or("初回認識の成果物がありません")?,
                &parameters.engine.model.path,
                duration,
            )?;
            let reasons = guard::hinted_reasons(&original, parameters.vocabulary.as_ref());
            if reasons.is_empty() || reasons != audit.reasons || audit.rejected.is_none() {
                return Err("再認識の理由と初回成果物が一致しません".into());
            }
        }
        RecognitionMode::Hinted | RecognitionMode::Unhinted
            if (audit.mode == RecognitionMode::Hinted) == hinted
                && audit.reasons.is_empty()
                && audit.rejected.is_none()
                && rejected.is_none() => {}
        _ => return Err("認識結果の採用モードが固定条件と一致しません".into()),
    }
    Ok((segments, Vec::new()))
}

fn saved_output(
    context: &JobContext<'_>,
    p: &Parameters,
    output: &UnitOutput,
    duration: i64,
) -> Result<SavedRecognition, String> {
    let bytes = context
        .artifacts()
        .read_analysis(&output.json_asset_id, &output.json_hash)?;
    let rejected = output
        .recognition
        .as_ref()
        .and_then(|a| a.rejected.as_ref())
        .map(|r| {
            context
                .artifacts()
                .read_analysis(&r.json_asset_id, &r.json_hash)
        })
        .transpose()?;
    checked_output(p, output, &bytes, rejected.as_deref(), duration)
}

fn checked_parameters(context: &JobContext<'_>, spec: &JobSpec) -> Result<Parameters, String> {
    decode_parameters(spec, |snapshot| {
        context.transcription_inputs().verify_vocabulary(snapshot)
    })
}

fn decode_parameters(
    spec: &JobSpec,
    mut verify: impl FnMut(&crate::storage::VocabularySnapshot) -> Result<(), String>,
) -> Result<Parameters, String> {
    let parameters: Parameters =
        serde_json::from_value(spec.parameters.clone()).map_err(|e| e.to_string())?;
    if let Some(runtime) = &parameters.resident_runtime {
        runtime.accepts(asr::adapter(&parameters.engine)?.descriptor().worker)?;
    }
    if parameters.resident_runtime.is_none()
        || parameters.optimization_version != Some(crate::current_formats::OPTIMIZATION)
        || !matches!(
            parameters.recognition_policy,
            Some(
                RecognitionPolicy::GuardedVocabularyV2
                    | RecognitionPolicy::AdaptiveRecoveryV3
                    | RecognitionPolicy::AdapterV1
            )
        )
        || spec.kind != JobKind::Transcription
        || parameters.schema_version != crate::current_formats::TRANSCRIPTION
        || parameters.known_input.is_none()
        || spec.input_hash != parameters.source.manifest_hash
        || spec.total_units != Some(parameters.units.len() as i64)
        || parameters.units != planned_units(&parameters.source, parameters.known_input.as_ref())?
    {
        return Err("解析ジョブの入力計画が不正です".into());
    }
    match (&parameters.vocabulary, parameters.schema_version) {
        (Some(snapshot), crate::current_formats::TRANSCRIPTION)
            if parameters.engine.prompt == snapshot.actual_prompt =>
        {
            verify(snapshot)?;
        }
        _ => return Err("固定用語とエンジンへのヒントが一致しません".into()),
    }
    if parameters.recognition_policy.is_some()
        && parameters.vocabulary.as_ref().is_none_or(|v| {
            v.method
                != asr::adapter(&parameters.engine)
                    .map(|a| a.descriptor().vocabulary_method)
                    .unwrap_or("")
        })
    {
        return Err("新しい認識ポリシーと用語方式が一致しません".into());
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
    if checkpoint
        .pending_recovery
        .as_ref()
        .is_some_and(|p| p.index != checkpoint.outputs.len())
        || checkpoint.outputs.len() as i64 != job.completed_units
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

#[cfg(test)]
pub(crate) fn enqueue(
    storage: &Storage,
    meeting_id: &str,
    operation_id: &str,
    engine: AsrConfig,
    profile: &str,
) -> Result<JobSnapshot, String> {
    enqueue_with_stamp(storage, meeting_id, operation_id, engine, profile, None)
}
pub(crate) fn enqueue_with_stamp(
    storage: &Storage,
    meeting_id: &str,
    operation_id: &str,
    mut engine: AsrConfig,
    profile: &str,
    expected: Option<crate::storage::VocabularyStamp>,
) -> Result<JobSnapshot, String> {
    storage.require_model_storage()?;
    let verification = crate::local_engine::verification::Scope::join_or_enter(true)?;
    let audio_verification = crate::audio::reuse::Scope::join_or_enter()?;
    if !matches!(profile, "standard" | "high_accuracy") {
        return Err("解析プロファイルが不正です".into());
    }
    if let Err(error) = engine.verify(&|| false) {
        if engine
            .backend
            .as_ref()
            .is_some_and(|backend| backend.id == asr::TRANSDUCER)
            && engine.vad_options.unwrap_or_default().enabled
            && engine
                .vad_model
                .as_ref()
                .is_some_and(|model| model.verify(&|| false).is_err())
        {
            return Err(format!("Silero VAD を確認できません。ReazonSpeech のモデルを準備し直してください（{error}）"));
        }
        return Err(error);
    }
    let selected =
        storage.job_model_selection(meeting_id, operation_id, profile, Execution::Asr(&engine))?;
    storage.ensure_meeting_mix(meeting_id, &|| false, &|_, _| {})?;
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
    let extra = engine.prompt.clone();
    audio_verification.verify()?;
    verification.finish(&|| false)?;
    let descriptor = asr::adapter(&engine)?.descriptor();
    let replay = storage
        .list_jobs(meeting_id)?
        .into_iter()
        .find(|job| job.operation_id == operation_id);
    let existing = replay
        .as_ref()
        .map(|job| storage.fixed_job_input(&job.id))
        .transpose()?;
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
    storage.enqueue_with_vocabulary_method(meeting_id,operation_id,&extra,expected,descriptor.vocabulary_method,move |snapshot| {
        engine.prompt=snapshot.actual_prompt.clone();
        let profile_snapshot = managed::attach(serde_json::json!({"profile":profile,"engine":asr::engine(&engine),"backendId":descriptor.id,"adapterRevision":descriptor.revision,"modelSha256":engine.model.sha256,"qualityStatus":"unverified"}), selected)?;
        if continuous {
            let input_hash = source.manifest_hash.clone();
            let parameters = super::reazon_continuous::parameters(
                source, known_input.ok_or("連続 VAD の保存区間がありません")?, engine,
                resident_runtime.ok_or("連続 VAD のワーカーがありません")?, snapshot, optimization_version,
            )?;
            return Ok(JobSpec { meeting_id: meeting_id.into(), kind: JobKind::Transcription, operation_id: operation_id.into(), input_analysis_id: None, input_hash, profile_snapshot, parameters, total_units: None });
        }
        let acceleration_policy=if !descriptor.supports_gpu {None}else if cfg!(target_os="macos"){Some(AccelerationPolicy::AutoMetalV1)}else if cfg!(windows)&&resident_runtime.as_ref().is_some_and(|r|r.gpu.is_some()){Some(AccelerationPolicy::AutoVulkanV1)}else{None};
        let recognition_policy=asr::adapter(&engine)?.recognition_policy();
        let units = planned_units(&source, known_input.as_ref())?;
        let total = units.len() as i64;
        let parameters=Parameters{optimization_version,resident_runtime,schema_version:crate::current_formats::TRANSCRIPTION,source,engine,units,vocabulary:Some(snapshot),known_input,recognition_policy:Some(recognition_policy),acceleration_policy};
        Ok(JobSpec { meeting_id: meeting_id.into(), kind: JobKind::Transcription, operation_id: operation_id.into(), input_analysis_id: None, input_hash: parameters.source.manifest_hash.clone(), profile_snapshot, parameters: serde_json::to_value(parameters).map_err(|e| e.to_string())?, total_units: Some(total) })
    })
}

pub(super) fn run(
    context: &JobContext<'_>,
    spec: JobSpec,
    checkpoint: Option<serde_json::Value>,
) -> Result<Option<String>, ProcessingError> {
    let parameters = checked_parameters(context, &spec)?;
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
    // Reads during hashing/worker polling need only the current run state.
    // Check immediately at unit boundaries and keep the durable commit guards.
    let last_running_check = Cell::new(None::<Instant>);
    let cancelled_by_db = Cell::new(false);
    let check_cancelled = |force| {
        if context.stopping() || cancelled_by_db.get() {
            return true;
        }
        if force
            || last_running_check
                .get()
                .is_none_or(|checked| checked.elapsed() >= Duration::from_millis(50))
        {
            cancelled_by_db.set(!context.is_running().unwrap_or(false));
            last_running_check.set(Some(Instant::now()));
        }
        cancelled_by_db.get()
    };
    let cancelled = || check_cancelled(false);
    let attempt = (|| {
        let mut runtime = parameters.engine.clone();
        if let Some(policy) = parameters.acceleration_policy {
            policy.configure(&mut runtime);
        }
        if parameters.acceleration_policy == Some(AccelerationPolicy::AutoVulkanV1) {
            if checkpoint.acceleration.is_none() {
                if !checkpoint.outputs.is_empty() {
                    return Err(
                        "保存済み区間に対応するGPU固定情報がありません。結果を保持しています"
                            .into(),
                    );
                }
                let directory = context.artifacts().unit_directory(0)?;
                let Some(resolved) =
                    windows_acceleration::resolve(&runtime, &directory, &cancelled)?
                else {
                    return Ok(None);
                };
                checkpoint.acceleration = Some(resolved);
                context.emit_job(context.checkpoint(
                    job.completed_units,
                    job.completed_units,
                    serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?,
                )?);
            }
            checkpoint
                .acceleration
                .as_ref()
                .unwrap()
                .configure(&mut runtime)?;
        }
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
            if check_cancelled(true) {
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
                                        .map(|a| a.descriptor().worker)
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
            let adaptive =
                parameters.recognition_policy == Some(RecognitionPolicy::AdaptiveRecoveryV3);
            let guarded = if checkpoint.pending_recovery.is_some() {
                Err(ProcessingError::quality("再認識を再開", vec![]))
            } else {
                asr::adapter(&runtime)?.guarded(
                    &runtime,
                    &directory,
                    duration,
                    parameters.recognition_policy.is_some(),
                    parameters.recognition_policy.is_some(),
                    parameters.vocabulary.as_ref(),
                    &observed_cancelled,
                )
            };
            let (outcome, recovered) = match guarded {
                Ok(Some(value)) => (value, false),
                Ok(None) => return Ok(None),
                Err(error) if adaptive && error.is_quality_rejection() => {
                    let state = checkpoint
                        .pending_recovery
                        .as_ref()
                        .map(|pending| {
                            let bytes = context.artifacts().read_analysis(
                                &pending.reference.json_asset_id,
                                &pending.reference.json_hash,
                            )?;
                            serde_json::from_slice::<recovery::State>(&bytes)
                                .map_err(|e| e.to_string())
                        })
                        .transpose()?;
                    let rate = u64::from(parameters.source.tracks[unit.track_index].sample_rate);
                    let first = (unit.core_first - unit.window_first) * 16_000 / rate;
                    let end = (unit.core_end - unit.window_first) * 16_000 / rate;
                    let path = recovery::run(
                        &runtime,
                        &parameters.engine.model.path,
                        &directory,
                        first,
                        end,
                        state,
                        &observed_cancelled,
                        &mut |state| {
                            let path = directory
                                .join(format!("recovery-progress-{}.json", uuid::Uuid::new_v4()));
                            crate::restored_processing::write_new(
                                &path,
                                &serde_json::to_vec(state).map_err(|e| e.to_string())?,
                            )?;
                            let asset = context.artifacts().register(&path, "application/json")?;
                            checkpoint.pending_recovery = Some(PendingRecovery {
                                index,
                                reference: ResultReference {
                                    json_asset_id: asset.id,
                                    json_hash: asset.content_hash,
                                },
                            });
                            context.emit_job(context.checkpoint(
                                index as i64,
                                index as i64,
                                serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?,
                            )?);
                            Ok(())
                        },
                    )?;
                    let Some(selected) = path else {
                        return Ok(None);
                    };
                    (
                        guard::Outcome {
                            selected,
                            rejected: None,
                            reasons: vec![],
                        },
                        true,
                    )
                }
                Err(error) => return Err(error),
            };
            transient_progress.clear();
            if check_cancelled(true) {
                return Ok(None);
            }
            managed::verify(
                &spec.profile_snapshot,
                Execution::Asr(&parameters.engine),
                &cancelled,
            )?;
            let register_result = |path: &std::path::Path| -> Result<_, String> {
                let mut result_path = path.to_owned();
                if !recovered && runtime.model.path != parameters.engine.model.path {
                    let bytes =
                        crate::restored_processing::read_local(path, 8 * 1024 * 1024, &cancelled)?;
                    let normalized = asr::adapter(&runtime)?.logical_output(
                        &bytes,
                        &runtime,
                        &parameters.engine,
                        duration,
                    )?;
                    result_path = path.with_file_name("logical-result.json");
                    crate::restored_processing::write_new(&result_path, &normalized)?;
                }
                context
                    .artifacts()
                    .register(&result_path, "application/json")
            };
            let json = register_result(&outcome.selected)?;
            let rejected = outcome
                .rejected
                .as_deref()
                .map(register_result)
                .transpose()?
                .map(|r| ResultReference {
                    json_asset_id: r.id,
                    json_hash: r.content_hash,
                });
            let recognition = parameters
                .recognition_policy
                .is_some()
                .then(|| RecognitionAudit {
                    mode: if recovered {
                        RecognitionMode::Recovered
                    } else if rejected.is_some() {
                        RecognitionMode::Fallback
                    } else if runtime.prompt.is_empty() {
                        RecognitionMode::Unhinted
                    } else {
                        RecognitionMode::Hinted
                    },
                    reasons: outcome.reasons,
                    rejected,
                });
            checkpoint.pending_recovery = None;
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
        let mut ignored = Some(std::collections::BTreeMap::new());
        let mut review_ranges = Vec::<recovery::ReviewRange>::new();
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
            if output
                .recognition
                .as_ref()
                .is_some_and(|a| a.mode == RecognitionMode::Recovered)
            {
                let bytes = context
                    .artifacts()
                    .read_analysis(&output.json_asset_id, &output.json_hash)?;
                let rate = u64::from(track.sample_rate);
                let (_, state) = recovery::checked(
                    &bytes,
                    &parameters.engine.model.path,
                    duration,
                    (unit.core_first - unit.window_first) * 16_000 / rate,
                    (unit.core_end - unit.window_first) * 16_000 / rate,
                )?;
                let window_start = (unit.window_first * 1_000_000 / rate) as i64;
                for (first, end) in state.review() {
                    review_ranges.push(recovery::ReviewRange {
                        track_id: track.id.clone(),
                        start_us: origin + window_start + first,
                        end_us: (origin + window_start + end).min(known_end),
                        reason: "repetition_after_recovery".into(),
                    });
                }
            }
            let (segments, exclusions) = saved_output(context, &parameters, output, duration)?;
            collect_ignored_hotwords(&mut ignored, exclusions);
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
        let mut config = serde_json::json!({"jobId":context.job_id(),"specHash":job.spec_hash,"retryOfJobId":job.retry_of_job_id,"attempt":job.attempt,"diarization":"pending","timelineAlignment":"unverified","chunkSeconds":120,"contextSeconds":2,"ownership":"segment_midpoint","vocabulary":parameters.vocabulary});
        config["transcriptionMode"] = serde_json::json!("windowed_v4");
        review_ranges.sort_by_key(|r| (r.track_id.clone(), r.start_us, r.end_us));
        let mut merged = Vec::<ReviewRange>::new();
        for range in review_ranges {
            if let Some(last) = merged.last_mut().filter(|r| {
                r.track_id == range.track_id
                    && r.reason == range.reason
                    && r.end_us >= range.start_us
            }) {
                last.end_us = last.end_us.max(range.end_us);
            } else {
                merged.push(range);
            }
        }
        let review_ranges = merged;
        config["reviewRanges"] = serde_json::to_value(&review_ranges).map_err(|e| e.to_string())?;
        config["completionStatus"] = serde_json::json!(if review_ranges.is_empty() {
            "complete"
        } else {
            "needs_review"
        });
        if let Some(policy) = parameters.recognition_policy {
            config["recognitionPolicy"] =
                serde_json::to_value(policy).map_err(|e| e.to_string())?;
        }
        if parameters.recognition_policy.is_some() {
            config["recognitionAudit"] = serde_json::json!(checkpoint.outputs.iter().map(|o| serde_json::json!({"index":o.index,"mode":o.recognition.as_ref().map(|a|a.mode),"reasons":o.recognition.as_ref().map(|a|&a.reasons)})).collect::<Vec<_>>());
        }
        if let Some(policy) = parameters.acceleration_policy {
            config["accelerationPolicy"] =
                serde_json::to_value(policy).map_err(|e| e.to_string())?;
        }
        if let Some(known) = &parameters.known_input {
            config["audioCoverage"] = serde_json::json!({"mode":"known_runs","runCount":known.runs.len(),"missingRangeCount":known.gaps.iter().filter(|gap|!gap.recovered).count(),"timeBase":"meeting"});
        }
        if check_cancelled(true) {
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
            &ignored
                .unwrap_or_default()
                .into_iter()
                .map(|(term, reason)| mon_contracts::IgnoredHotword { term, reason })
                .collect::<Vec<_>>(),
        )?;
        context.emit_job(context.snapshot()?);
        Ok(Some(candidate))
    })();
    if check_cancelled(true) {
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
mod recognition_policy_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gpu_policy_is_optional_versioned_and_preserves_base_configuration() {
        let base = AsrConfig {
            backend: None,
            executable: whisper::Fingerprint {
                path: "/cli".into(),
                size: 1,
                sha256: "a".repeat(64),
            },
            model: whisper::Fingerprint {
                path: "/model".into(),
                size: 1,
                sha256: "b".repeat(64),
            },
            vad_model: None,
            vad_options: None,
            threads: 4,
            use_gpu: false,
            prompt: "登録用語".into(),
        };
        let mut configured = base.clone();
        AccelerationPolicy::AutoMetalV1.configure(&mut configured);
        assert_eq!(configured.use_gpu, cfg!(target_os = "macos"));
        assert_eq!(configured.model, base.model);
        assert_eq!(configured.executable, base.executable);
        assert_eq!(configured.threads, base.threads);
        assert_eq!(configured.prompt, base.prompt);
        assert!(!base.use_gpu);
        assert_eq!(
            serde_json::to_value(AccelerationPolicy::AutoMetalV1).unwrap(),
            json!("autoMetalV1")
        );
        assert!(serde_json::from_value::<AccelerationPolicy>(json!("unknownPolicy")).is_err());
    }
}
