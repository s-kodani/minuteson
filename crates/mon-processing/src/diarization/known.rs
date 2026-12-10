//! One native diarization call over the shared, time-aligned meeting WAV.
use super::*;
use crate::storage::KnownInput;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) use crate::storage::diarization::plan::Policy;
use crate::storage::diarization::plan::{envelope, run_frames, validate};

// Windows では先頭の分岐で return するため、以降は他の OS 用のコードになる。
#[cfg_attr(windows, allow(unreachable_code))]
pub fn helper_path() -> Result<PathBuf, String> {
    #[cfg(windows)]
    return windows_embedding();
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    // Tests inject an owned signed binary, without changing production lookup.
    #[cfg(any(test, feature = "test-support"))]
    if let Some(path) = std::env::var_os("MON_EMBEDDING_HELPER") {
        paths.push(PathBuf::from(path));
    }
    if let Some(macos) = executable
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == "MacOS"))
    {
        if let Some(contents) = macos.parent() {
            paths.push(contents.join("Resources/mon-speaker-embedding"));
        }
    }
    paths.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probes/speaker-embedding/.build/mon-speaker-embedding"),
    );
    for path in paths {
        if let Ok(path) = path.canonicalize() {
            if path.is_file()
                && std::process::Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&path)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            {
                return Ok(path);
            }
        }
    }
    Err("署名済み話者特徴量ヘルパーがありません。Mac用ビルドまたはprobes/speaker-embedding/build.shを実行してください".into())
}

#[allow(clippy::too_many_arguments)]
pub fn enqueue(
    storage: &Storage,
    request: MinutesJobRequest,
    engine: SherpaConfig,
    profile: &str,
    tracks: Vec<TrackSettings>,
    transcription_job: Option<&str>,
    source: RecordedAudioPlan,
    known: KnownInput,
    _helper: Option<&Path>,
) -> Result<JobSnapshot, String> {
    let verification = crate::local_engine::verification::Scope::join_or_enter(true)?;
    if !matches!(profile, "standard" | "high_accuracy") {
        return Err("話者分離のプロファイルが不正です".into());
    }
    engine.verify(&|| false)?;
    let selected = storage.job_model_selection(
        &request.meeting_id,
        &request.operation_id,
        profile,
        Execution::Sherpa(&engine),
    )?;
    storage.verify_meeting_asset(
        &request.meeting_id,
        &source.manifest_asset_id,
        &source.manifest_hash,
    )?;
    let mut parameters = Parameters {
        optimization_version: storage
            .optimization_version_for_operation(&request.meeting_id, &request.operation_id)?,
        completion_after: super::completion_after(
            storage,
            &request.meeting_id,
            &request.operation_id,
        )?,
        attribution_policy: super::attribution_policy(
            storage,
            &request.meeting_id,
            &request.operation_id,
        )?,
        resident_runtime: crate::local_engine::resident::prepare_job(
            storage,
            &request.meeting_id,
            &request.operation_id,
            "sherpa",
        )?,
        source,
        engine,
        tracks,
        manual_assignment_hash: String::new(),
        known_input: Some(known),
        matching: Some(Policy::fixed()),
    };
    let known = validate(&parameters)?;
    let total = known.runs.len() as i64;
    let profile = managed::attach(
        serde_json::json!({"profile":profile,"engine":"sherpa-onnx","segmentationSha256":parameters.engine.segmentation_model.sha256,"embeddingSha256":parameters.engine.embedding_model.sha256,"qualityStatus":"unverified"}),
        selected,
    )?;
    verification.finish(&|| false)?;
    storage.enqueue_diarization_source_version(
        request,
        profile,
        transcription_job,
        crate::current_formats::DIARIZATION,
        move |input| {
            if input.audio_manifest_hash != parameters.source.manifest_hash {
                return Err("文字起こしと保存音声の由来が一致しません".into());
            }
            for utterance in &input.analysis.utterances {
                if !parameters.source.tracks.iter().any(|track| {
                    track.id == utterance.track_id
                        && utterance.start_us >= track.start_us
                        && utterance.end_us <= track.end_us
                }) {
                    return Err("発言のトラック・時刻が固定保存音声と一致しません".into());
                }
            }
            parameters.manual_assignment_hash = input.manual_assignment_hash.clone();
            Ok((
                serde_json::to_value(parameters).map_err(|e| e.to_string())?,
                total,
            ))
        },
    )
}

// Bound decoded native output before constructing the candidate.
#[derive(Default)]
struct SavedLimits {
    segments: usize,
}
impl SavedLimits {
    fn add(&mut self, result: &ResultFile) -> Result<(), String> {
        self.segments = self
            .segments
            .checked_add(result.segments.len())
            .ok_or("話者区間件数が範囲外です")?;
        if self.segments > 100_000 {
            return Err("会議全体の話者区間が上限を超えています".into());
        }
        Ok(())
    }
}

pub(super) fn checked_parameters(
    context: &JobContext<'_>,
    spec: &JobSpec,
) -> Result<Parameters, String> {
    let envelope = envelope(spec)?;
    let input = context.diarization_inputs().load()?;
    if envelope.request.operation_id != context.initial_operation()?
        || envelope.diarization.source.manifest_hash != input.audio_manifest_hash
        || envelope.diarization.manual_assignment_hash != input.manual_assignment_hash
    {
        return Err("保存区間別の固定入力・割り当てが不正です".into());
    }
    Ok(envelope.diarization)
}

pub(super) fn preflight(
    context: &JobContext<'_>,
    spec: &JobSpec,
    parameters: &Parameters,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<mon_media::playback::PreparedAudio>, String> {
    let known = validate(parameters)?;
    let runtime = parameters.engine.clone();
    runtime.verify(cancelled)?;
    managed::verify(
        &spec.profile_snapshot,
        Execution::Sherpa(&parameters.engine),
        cancelled,
    )?;
    let expected = (parameters.source.clone(), Some(known.clone()));
    if context.audio().recorded_input()? != expected {
        return Err("固定した保存音声・欠損・時計が変更されています".into());
    }
    context.artifacts().verify(
        &parameters.source.manifest_asset_id,
        &parameters.source.manifest_hash,
    )?;
    context.audio().verify_mix_sources(cancelled)?;
    let mut prepared = Vec::new();
    // Verify each physical source once at admission, not one open/hash scan for
    // every gap. A new unit opens only its restricted run, retaining bounded FDs.
    for track in &parameters.source.tracks {
        prepared.push(context.audio().prepare_track(track, cancelled)?);
    }
    if context.audio().recorded_input()? != expected {
        return Err("準備中に固定保存区間が変更されています".into());
    }
    Ok(prepared)
}

fn validate_result(
    result: &ResultFile,
    spec: &JobSpec,
    parameters: &Parameters,
    index: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let known = validate(parameters)?;
    let run = known.runs.get(index).ok_or("保存結果の区間が範囲外です")?;
    let track = &parameters.source.tracks[run.track_index];
    if result.schema_version != 2
        || result.origin_operation_id != spec.parameters["request"]["operationId"]
        || Some(result.input_analysis_id.as_str()) != spec.input_analysis_id.as_deref()
        || result.input_hash != spec.input_hash
        || result.source_manifest_hash != parameters.source.manifest_hash
        || result.track_id != track.id
        || result.track_start_us != run.start_us
        || result.duration_us != (run_frames(parameters, index)? * 1_000_000 / 16000) as i64
        || result.engine != parameters.engine
        || result.num_speakers != parameters.tracks[run.track_index].num_speakers
        || result.run.as_ref() != Some(run)
        || result.matching != parameters.matching
        || result.execution.is_some() != parameters.engine.backend.is_some()
    {
        return Err("保存区間の話者結果・抽出条件の由来が一致しません".into());
    }
    if let Some(execution) = &result.execution {
        execution.validate()?;
    }
    if cancelled() {
        return Err("話者結果の検証を中断しました".into());
    }
    sherpa::validate_saved_segments(&result.segments, result.num_speakers, result.duration_us)?;
    Ok(())
}

pub(super) fn load_output(
    context: &JobContext<'_>,
    spec: &JobSpec,
    parameters: &Parameters,
    output: &UnitOutput,
    cancelled: &impl Fn() -> bool,
) -> Result<ResultFile, String> {
    let known = validate(parameters)?;
    let run = known
        .runs
        .get(output.index)
        .ok_or("再開保存区間の位置が不正です")?;
    let track = &parameters.source.tracks[run.track_index];
    context
        .artifacts()
        .verify_cancellable(&output.wav_asset_id, &output.wav_hash, cancelled)?;
    if output.wav_asset_id != track.chunks[0].asset_id || output.wav_hash != track.chunks[0].hash {
        return Err("話者解析の共通音声参照が一致しません".into());
    }
    let bytes = context
        .artifacts()
        .read_analysis(&output.result_asset_id, &output.result_hash)?;
    let result: ResultFile = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    validate_result(&result, spec, parameters, output.index, cancelled)?;
    let bytes = context.artifacts().read(
        &output.stdout_asset_id,
        &output.stdout_hash,
        "text/plain",
        16 * 1024 * 1024,
    )?;
    if backend::parse_with_merges(
        &bytes,
        &parameters.engine,
        result.num_speakers,
        result.duration_us,
    )? != (result.segments.clone(), result.speaker_merges.clone())
    {
        return Err("保存区間の話者結果と元出力が一致しません".into());
    }
    Ok(result)
}

pub fn run(
    context: &JobContext<'_>,
    runtime_progress: &impl Fn(super::runtime::Progress),
) -> Result<Option<String>, String> {
    let (spec, raw) = context.fixed_input()?;
    let parameters = checked_parameters(context, &spec)?;
    let optimization =
        crate::processing_optimization::Scope::enter(parameters.optimization_version)?;
    let _resident = context.enter_resident_runtime(parameters.resident_runtime.as_ref())?;
    let job = context.snapshot()?;
    let mut checkpoint = checked_checkpoint(&job, raw)?;
    let cancelled = || {
        context.stopping()
            || context
                .snapshot()
                .map_or(true, |job| job.state != "running")
    };
    let attempt = (|| {
        let runtime = parameters.engine.clone();
        preflight(context, &spec, &parameters, &cancelled)?;
        let known = validate(&parameters)?;
        let mut results = Vec::new();
        let mut limits = SavedLimits::default();
        for output in &checkpoint.outputs {
            let result = load_output(context, &spec, &parameters, output, &cancelled)?;
            limits.add(&result)?;
            results.push(result);
        }
        for (index, run) in known.runs.iter().enumerate().skip(checkpoint.outputs.len()) {
            if cancelled() {
                return Ok(None);
            }
            let track = &parameters.source.tracks[run.track_index];
            let directory = context.artifacts().unit_directory(index)?;
            let wave_path = context.audio().mix_path(track)?;
            let input = crate::transcription::input::Input::new(
                &wave_path,
                run.first_frame,
                run.end_frame,
                &cancelled,
            )?;
            input.write(&directory)?;
            let frames = input.frames();
            if frames != run_frames(&parameters, index)? {
                return Err("話者解析の入力範囲が一致しません".into());
            }
            let native_duration = (frames * 1_000_000 / 16000) as i64;
            let observer = super::runtime::Observer::new(&job, index, runtime_progress);
            observer.emit(0, false);
            let Some(completed) = backend::run_meeting(
                &runtime,
                parameters.tracks[run.track_index].num_speakers,
                &directory,
                native_duration,
                &cancelled,
                &|value| observer.emit(value, false),
            )?
            else {
                return Ok(None);
            };
            observer.emit(10_000, true);
            let native_output = crate::restored_processing::read_local(
                &directory.join("stdout.log"),
                16 * 1024 * 1024,
                &cancelled,
            )?;
            let (_, speaker_merges) = backend::parse_with_merges(
                &native_output,
                &runtime,
                parameters.tracks[run.track_index].num_speakers,
                native_duration,
            )?;
            let result = ResultFile {
                schema_version: 2,
                origin_operation_id: spec.parameters["request"]["operationId"]
                    .as_str()
                    .ok_or("元操作がありません")?
                    .into(),
                input_analysis_id: spec
                    .input_analysis_id
                    .clone()
                    .ok_or("固定入力版がありません")?,
                input_hash: spec.input_hash.clone(),
                source_manifest_hash: parameters.source.manifest_hash.clone(),
                track_id: track.id.clone(),
                track_start_us: run.start_us,
                duration_us: native_duration,
                engine: parameters.engine.clone(),
                num_speakers: parameters.tracks[run.track_index].num_speakers,
                segments: completed.segments,
                speaker_merges,
                run: Some(run.clone()),
                matching: parameters.matching.clone(),
                execution: completed.execution,
            };
            validate_result(&result, &spec, &parameters, index, &cancelled)?;
            limits.add(&result)?;
            let bytes = serde_json::to_vec(&result).map_err(|e| e.to_string())?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err("保存区間の話者結果が容量上限を超えています".into());
            }
            crate::restored_processing::write_new(&directory.join("result.json"), &bytes)?;
            let wav = &track.chunks[0];
            let mut stdout_path = directory.join("stdout.log");
            if runtime != parameters.engine {
                let bytes = crate::restored_processing::read_local(
                    &stdout_path,
                    16 * 1024 * 1024,
                    &cancelled,
                )?;
                let normalized = backend::logical_output(
                    &bytes,
                    &runtime,
                    &parameters.engine,
                    parameters.tracks[run.track_index].num_speakers,
                    native_duration,
                )?;
                stdout_path = directory.join("logical-stdout.log");
                crate::restored_processing::write_new(&stdout_path, &normalized)?;
            }
            let stdout = context.artifacts().register(&stdout_path, "text/plain")?;
            let json = context
                .artifacts()
                .register(&directory.join("result.json"), "application/json")?;
            let output = UnitOutput {
                index,
                wav_asset_id: wav.asset_id.clone(),
                wav_hash: wav.hash.clone(),
                stdout_asset_id: stdout.id,
                stdout_hash: stdout.content_hash,
                result_asset_id: json.id,
                result_hash: json.content_hash,
            };
            let verified = load_output(context, &spec, &parameters, &output, &cancelled)?;
            checkpoint.outputs.push(output);
            let saved = match context.checkpoint(
                index as i64,
                index as i64 + 1,
                serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?,
            ) {
                Ok(job) => job,
                Err(error) => {
                    checkpoint.outputs.pop();
                    return Err(error);
                }
            };
            let paused = saved.state == "paused";
            results.push(verified);
            context.emit_job(saved);
            if paused {
                return Ok(None);
            };
        }
        if cancelled() {
            return Ok(None);
        };
        preflight(context, &spec, &parameters, &cancelled)?;
        for (index, output) in checkpoint.outputs.iter().enumerate() {
            if load_output(context, &spec, &parameters, output, &cancelled)? != results[index] {
                return Err("公開前に保存区間の話者・特徴量が変化しました".into());
            }
        }
        optimization.finish(&cancelled)?;
        let input = context.diarization_inputs().load()?;
        let candidate = build_candidate(&spec, &job, &parameters, &input, &results, &cancelled)?;
        let id = context
            .diarization_result()
            .finish(checkpoint.outputs.len() as i64, candidate)?;
        context.emit_job(context.snapshot()?);
        Ok(Some(id))
    })();
    if cancelled() {
        let current = context.snapshot()?;
        if current.state == "running" && context.stopping() {
            context.request_exit_pause()?;
        }
        if context.snapshot()?.state == "pausing" {
            context.emit_job(context.checkpoint(
                checkpoint.outputs.len() as i64,
                checkpoint.outputs.len() as i64,
                serde_json::to_value(checkpoint).map_err(|e| e.to_string())?,
            )?);
        }
        if let Ok(Some(id)) = attempt {
            return Ok(Some(id));
        }
        return Ok(None);
    }
    attempt
}

fn build_candidate(
    spec: &JobSpec,
    job: &JobSnapshot,
    parameters: &Parameters,
    input: &DiarizationInput,
    results: &[ResultFile],
    _cancelled: &impl Fn() -> bool,
) -> Result<AnalysisInput, String> {
    let known = validate(parameters)?;
    if results.len() != known.runs.len() {
        return Err("保存区間の話者結果が揃っていません".into());
    }
    let mut limits = SavedLimits::default();
    for result in results {
        limits.add(result)?;
    }
    let track = &parameters.source.tracks[0];
    let result = results.first().ok_or("会議全体の話者結果がありません")?;
    let labels: Vec<_> = result
        .segments
        .iter()
        .map(|s| s.speaker)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let keys: Vec<_> = labels
        .iter()
        .map(|id| format!("meeting:speaker_{id:02}"))
        .collect();
    let has_text = input
        .analysis
        .utterances
        .iter()
        .any(|u| !u.recognized_text.trim().is_empty());
    let mut speakers: Vec<_> = labels
        .iter()
        .zip(&keys)
        .map(|(id, key)| SpeakerInput {
            key: key.clone(),
            label: format!("話者{}", id + 1),
        })
        .collect();
    if !has_text {
        speakers.clear();
    }
    for speaker in &input.analysis.speakers {
        if input
            .analysis
            .utterances
            .iter()
            .any(|u| input.manual_utterances.contains(&u.id) && u.speaker_ids.contains(&speaker.id))
        {
            speakers.push(SpeakerInput {
                key: format!("prior:{}", speaker.id),
                label: speaker.label.clone(),
            });
        }
    }
    let segments: Vec<_> = result
        .segments
        .iter()
        .map(|s| Segment {
            start_us: s.start_us,
            end_us: s.end_us,
            speaker: labels.binary_search(&s.speaker).unwrap() as u32,
        })
        .collect();
    let raw_segments = result
        .segments
        .iter()
        .map(|s| SpeakerSegmentInput {
            track_id: track.id.clone(),
            speaker_key: has_text.then(|| format!("meeting:speaker_{:02}", s.speaker)),
            start_us: s.start_us,
            end_us: s.end_us,
            overlap_group: None,
            confidence: None,
        })
        .collect();
    let mut timelines = BTreeMap::new();
    timelines.insert(
        track.id.clone(),
        (0, Timeline::build(&segments, result.duration_us)?, keys),
    );
    let observed = vec![labels.len()];
    let unresolved = vec![0_usize];
    let mut utterances = Vec::new();
    for original in &input.analysis.utterances {
        let (offset, timeline, keys) = timelines
            .get(&original.track_id)
            .ok_or("発言の固定トラックがありません")?;
        let contained = known.runs.iter().any(|run| {
            parameters.source.tracks[run.track_index].id == original.track_id
                && original.start_us >= run.start_us
                && original.end_us <= run.end_us
        });
        let speaker_keys = if input.manual_utterances.contains(&original.id) {
            original
                .speaker_ids
                .iter()
                .map(|id| format!("prior:{id}"))
                .collect()
        } else if !contained {
            vec![]
        } else {
            match timeline.attribute_with_policy(
                original.start_us - offset,
                original.end_us - offset,
                parameters.attribution_policy.is_some(),
            )? {
                Attribution::Assigned { speaker } => vec![keys[speaker as usize].clone()],
                Attribution::Overlap { speakers } => speakers
                    .iter()
                    .map(|speaker| keys[*speaker as usize].clone())
                    .collect(),
                _ => vec![],
            }
        };
        utterances.push(UtteranceInput {
            track_id: original.track_id.clone(),
            start_us: original.start_us,
            end_us: original.end_us,
            text: original.recognized_text.clone(),
            speaker_keys,
            confidence: None,
        });
    }
    let (engine, effective) = engine_record(parameters, result);
    Ok(AnalysisInput {
        audio_manifest_hash: parameters.source.manifest_hash.clone(),
        profile_snapshot: spec.profile_snapshot.clone(),
        config: serde_json::json!({"jobId":job.id,"specHash":job.spec_hash,"retryOfJobId":job.retry_of_job_id,"attempt":job.attempt,"inputAnalysisId":input.analysis.id,"inputContentHash":spec.input_hash,"diarization":engine,"tracks":parameters.tracks,"requestedSettings":parameters.engine,"effectiveSettings":effective,"speakerMerges":results.iter().flat_map(|r|r.speaker_merges.iter()).collect::<Vec<_>>(),"estimatedSpeakers":observed,"unmatchedRunGroups":unresolved,"speakerScope":"meeting_mix","speakerMatching":parameters.matching,"overlapDetection":"same_track_interval_intersection","ambiguousTurns":parameters.attribution_policy.as_deref().unwrap_or("keep_text_unknown_needs_split"),"manualAssignments":"preserved","timelineAlignment":"unverified","audioCoverage":{"mode":"known_runs","runCount":known.runs.len(),"missingRangeCount":known.gaps.iter().filter(|gap|!gap.recovered).count(),"timeBase":"meeting"}}),
        speakers,
        segments: raw_segments,
        utterances,
    })
}

/// The engine and the settings it actually applied, for the analysis record.
fn engine_record(
    parameters: &Parameters,
    result: &ResultFile,
) -> (&'static str, serde_json::Value) {
    if let Some(execution) = &result.execution {
        // The backend, preset and device that ran, including a CPU retry.
        return ("nemo-speech", serde_json::json!(execution));
    }
    let engine = &parameters.engine;
    let or = |value: u32, default: u32| if value == 0 { default } else { value };
    (
        "sherpa-onnx",
        serde_json::json!({"numClusters":parameters.tracks[0].num_speakers.map_or(-1,|n|n as i32),"clusterThresholdMilli":or(engine.cluster_threshold_milli,500),"minDurationOnMs":or(engine.min_duration_on_ms,300),"minDurationOffMs":or(engine.min_duration_off_ms,500)}),
    )
}

#[cfg(all(test, any(unix, windows)))]
#[path = "known_tests.rs"]
mod tests;

#[cfg(windows)]
pub fn windows_embedding() -> Result<PathBuf, String> {
    windows_helper(
        "embedding-index.json",
        "mon-speaker-embedding.exe",
        "特徴量ヘルパー",
    )
}

/// A helper in the bundled Windows runtime, checked against the size and SHA
/// that the build recorded in its index.
#[cfg(windows)]
pub(super) fn windows_helper(
    index_name: &str,
    helper_name: &str,
    label: &str,
) -> Result<PathBuf, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Index {
        schema_version: u32,
        name: String,
        bytes: u64,
        sha256: String,
    }
    let root = crate::local_engine::resident::windows_runtime_resources()?;
    use std::io::Read;
    let mut source = mon_models::package::Source::open_bundled(&root, index_name)?;
    let mut bytes = Vec::new();
    (&mut source.file)
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 4096 {
        return Err(format!("{label}の定義が上限を超えています"));
    }
    let index: Index = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if index.schema_version != 1 || index.name != helper_name {
        return Err(format!("{label}の定義が不正です"));
    }
    let path = root.join(index.name);
    let proof = crate::local_engine::Fingerprint::capture(&path, &|| false)?;
    if proof.size != index.bytes || proof.sha256 != index.sha256 {
        return Err(format!("同梱{label}の容量・SHAが一致しません"));
    }
    source.verify()?;
    Ok(path)
}
