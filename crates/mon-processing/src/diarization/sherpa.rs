#[cfg(test)]
use crate::local_engine::Fingerprint;
use crate::local_engine::{OwnedCommand, StableFile};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
#[cfg(test)]
use std::process::Command;
use std::process::Stdio;
use std::time::{Duration, Instant};

pub(super) mod progress;

const PROCESS_POLICY: mon_native::process::Policy =
    mon_native::process::Purpose::Diarization.policy();
const MAX_OUTPUT_BYTES: u64 = PROCESS_POLICY.stdout_bytes;
const MAX_LOG_BYTES: u64 = PROCESS_POLICY.stderr_bytes;
pub use mon_core::job::MAX_SPEAKERS;
pub(super) const MAX_SEGMENTS: usize = 100_000;
// sherpa-onnx 1.13.8 ComputeResult timestamps frame centers, including half
// the Pyannote receptive field (991 / 2 / 16000 = 30.969 ms). Allow that
// terminal offset plus float32 error near the WAV limit and printed rounding.
// Accepted ends are still clamped to the exact input duration before storage.
const TERMINAL_TOLERANCE_US: i64 = 50_000;

use mon_models::engine::sherpa::decimal;
pub use mon_models::engine::sherpa::{CaptureMode, SherpaConfig, SherpaSettings};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Segment {
    pub start_us: i64,
    pub end_us: i64,
    pub speaker: u32,
}

// Decode fixed three-decimal seconds without floating-point timestamp drift.
fn timestamp(value: &str) -> Result<i64, String> {
    let (seconds, millis) = value
        .split_once('.')
        .ok_or("話者区間の時刻形式が不正です")?;
    if seconds.is_empty()
        || !seconds.bytes().all(|b| b.is_ascii_digit())
        || millis.len() != 3
        || !millis.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("話者区間の時刻形式が不正です".into());
    }
    seconds
        .parse::<i64>()
        .ok()
        .and_then(|s| s.checked_mul(1_000_000))
        .and_then(|s| s.checked_add(millis.parse::<i64>().ok()? * 1000))
        .ok_or_else(|| "話者区間の時刻が範囲外です".into())
}

/// Validate saved conditions before interpreting their output.
pub(super) fn check_fixed_input(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
) -> Result<(), String> {
    config.validate_settings(num_speakers)?;
    // Fixed logical conditions can be unavailable after restore. Accept only
    // exact fingerprint placeholders in this pure parser, never at execution.
    for proof in config.files() {
        if !proof.path.is_absolute()
            && proof.path.to_str() != Some(format!("mon-unavailable:{}", proof.sha256).as_str())
        {
            return Err("話者分離の固定参照が不正です".into());
        }
        if proof
            .path
            .to_str()
            .is_none_or(|p| p.contains(['\0', '\n', '\r']) || p.len() > 4096)
            || proof.size == 0
            || proof.sha256.len() != 64
            || !proof
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("話者分離の固定指紋が不正です".into());
        }
    }
    Ok(())
}

pub fn parse_output(
    bytes: &[u8],
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    duration_us: i64,
) -> Result<Vec<Segment>, String> {
    parse_with_merges(bytes, config, num_speakers, duration_us).map(|(segments, _)| segments)
}

pub fn parse_with_merges(
    bytes: &[u8],
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    duration_us: i64,
) -> Result<(Vec<Segment>, Vec<SpeakerMerge>), String> {
    check_fixed_input(config, num_speakers)?;
    if bytes.len() as u64 > MAX_OUTPUT_BYTES || duration_us <= 0 {
        return Err("話者分離出力のサイズまたは音声時間が不正です".into());
    }
    let output = std::str::from_utf8(bytes).map_err(|_| "話者分離出力がUTF-8ではありません")?;
    let mut lines = output.lines();
    if lines.next() != Some(config.expected_header(num_speakers).as_str())
        || lines.next() != Some("Started")
    {
        return Err("sherpa-onnxの出力形式または固定設定が一致しません".into());
    }
    let mut result = Vec::new();
    let mut previous = None;
    let mut seen = HashSet::new();
    for line in lines {
        if result.len() >= MAX_SEGMENTS {
            return Err("話者区間数が上限を超えました".into());
        }
        let parts: Vec<&str> = line.split_ascii_whitespace().collect();
        if parts.len() != 4 || parts[1] != "--" {
            // No silently ignored garbage, logs, text, or silhouette scores
            // interpreted as identification probabilities.
            return Err("話者区間の出力形式が不正です".into());
        }
        let start_us = timestamp(parts[0])?;
        let end_us = timestamp(parts[2])?;
        let speaker_text = parts[3]
            .strip_prefix("speaker_")
            .ok_or("話者ラベルが不正です")?;
        let speaker = speaker_text
            .parse::<u32>()
            .map_err(|_| "話者ラベルが不正です")?;
        if speaker_text != format!("{speaker:02}")
            // Native cluster labels can be sparse. Their numeric value is
            // not the number of speakers; bound labels and count separately.
            || speaker as usize >= MAX_SEGMENTS
            || start_us >= duration_us
            || end_us <= start_us
            || end_us > duration_us.saturating_add(TERMINAL_TOLERANCE_US)
            // Native sorting precedes millisecond rounding; two printed
            // equal starts need not have ascending speaker IDs.
            || previous.is_some_and(|p| start_us < p)
            || !seen.insert((start_us, end_us, speaker))
        {
            return Err("話者区間の時刻・順序・人数が不正です".into());
        }
        previous = Some(start_us);
        result.push(Segment {
            start_us,
            end_us: end_us.min(duration_us),
            speaker,
        });
    }
    let merges = limit_speakers(&mut result, num_speakers);
    if !merges.is_empty() {
        let mut unique = HashSet::new();
        result.retain(|s| unique.insert((s.start_us, s.end_us, s.speaker)));
    }
    let labels: BTreeSet<_> = result.iter().map(|s| s.speaker).collect();
    if labels.len() > MAX_SPEAKERS as usize {
        return Err(format!(
            "自動推定した話者クラスタが多すぎます（{}個、上限{}個）。実人数ではなく過剰な分割の可能性があるため、話者分離結果を保存しませんでした。保存済み音声と本文は保持しています",
            labels.len(), MAX_SPEAKERS
        ));
    }
    // Preserve already bounded labels. If filtering leaves large sparse IDs,
    // renumber deterministically without merging distinct speakers or turns.
    if labels.last().is_some_and(|label| *label >= MAX_SPEAKERS) {
        let labels: Vec<_> = labels.into_iter().collect();
        for segment in &mut result {
            segment.speaker = labels.binary_search(&segment.speaker).unwrap() as u32;
        }
    }
    // Empty output may legitimately be silence. Stored IDs remain bounded.
    validate_saved_segments(&result, num_speakers, duration_us)?;
    Ok((result, merges))
}

/// The native short-input path bypasses clustering. Enforce the product's
/// maximum without inventing a speaker or attributing an undetected interval.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SpeakerMerge {
    pub start_us: i64,
    pub end_us: i64,
    pub from_speaker: u32,
    pub into_speaker: u32,
}

pub fn limit_speakers(segments: &mut [Segment], requested: Option<u32>) -> Vec<SpeakerMerge> {
    let Some(limit) = requested else {
        return vec![];
    };
    let mut durations = std::collections::BTreeMap::<u32, i64>::new();
    for s in segments.iter() {
        *durations.entry(s.speaker).or_default() += s.end_us - s.start_us;
    }
    if durations.len() <= limit as usize && durations.keys().all(|id| *id < limit) {
        return vec![];
    }
    let mut ranked: Vec<_> = durations.into_iter().collect();
    ranked.sort_by_key(|(id, duration)| (std::cmp::Reverse(*duration), *id));
    let retained: BTreeSet<_> = ranked
        .into_iter()
        .take(limit as usize)
        .map(|(id, _)| id)
        .collect();
    let originals = segments.to_vec();
    let mut destinations = std::collections::BTreeMap::<u32, (i64, u32)>::new();
    for s in originals.iter().filter(|s| !retained.contains(&s.speaker)) {
        if let Some(closest) = originals
            .iter()
            .filter(|v| retained.contains(&v.speaker))
            .map(|v| {
                let distance = (s.start_us - v.end_us).max(v.start_us - s.end_us).max(0);
                (distance, v.speaker)
            })
            .min()
        {
            destinations
                .entry(s.speaker)
                .and_modify(|v| *v = (*v).min(closest))
                .or_insert(closest);
        }
    }
    let mut merges = Vec::new();
    for s in segments.iter_mut() {
        if let Some((_, target)) = destinations.get(&s.speaker) {
            merges.push(SpeakerMerge {
                start_us: s.start_us,
                end_us: s.end_us,
                from_speaker: s.speaker,
                into_speaker: *target,
            });
            s.speaker = *target;
        }
    }
    let retained: Vec<_> = retained.into_iter().collect();
    for s in segments {
        s.speaker = retained.binary_search(&s.speaker).unwrap() as u32;
    }
    merges
}

pub fn validate_saved_segments(
    segments: &[Segment],
    num_speakers: Option<u32>,
    duration: i64,
) -> Result<(), String> {
    if duration <= 0
        || segments.len() > MAX_SEGMENTS
        || num_speakers.is_some_and(|n| !(1..=MAX_SPEAKERS).contains(&n))
    {
        return Err("保存済み話者区間の人数・時間・個数が不正です".into());
    }
    let mut previous = None;
    let mut seen = HashSet::new();
    for s in segments {
        if s.start_us < 0
            || s.start_us >= duration
            || s.end_us <= s.start_us
            || s.end_us > duration
            || s.speaker >= MAX_SPEAKERS
            || num_speakers.is_some_and(|n| s.speaker >= n)
            || previous.is_some_and(|p| s.start_us < p)
            || !seen.insert((s.start_us, s.end_us, s.speaker))
        {
            return Err("保存済み話者区間の時刻・順序・人数・重複が不正です".into());
        }
        previous = Some(s.start_us);
    }
    Ok(())
}

pub fn logical_output(
    bytes: &[u8],
    runtime: &SherpaConfig,
    logical: &SherpaConfig,
    speakers: Option<u32>,
    duration: i64,
) -> Result<Vec<u8>, String> {
    let segments = parse_output(bytes, runtime, speakers, duration)?;
    let header = runtime.expected_header(speakers);
    let tail = std::str::from_utf8(bytes)
        .map_err(|e| e.to_string())?
        .strip_prefix(&header)
        .ok_or("実行条件のヘッダーがありません")?;
    let normalized = format!("{}{tail}", logical.expected_header(speakers)).into_bytes();
    if parse_output(&normalized, logical, speakers, duration)? != segments {
        return Err("再結合で保存済み話者区間が変化しました".into());
    }
    Ok(normalized)
}

// Whole-track unit; an unfinished inference is killed and never checkpointed.
// Caller uses a new task-owned directory and verifies persisted provenance.
#[cfg(test)]
pub fn run_track(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    directory: &Path,
    duration_us: i64,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Vec<Segment>>, String> {
    run_track_observed(
        config,
        num_speakers,
        directory,
        duration_us,
        timeout,
        cancelled,
        &|_| {},
    )
}

// Package checks execute the upstream CLI, which accepts a complete WAV but
// does not implement MON's private worker range options.
pub fn run_standalone_track(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    directory: &Path,
    duration_us: i64,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Vec<Segment>>, String> {
    run(
        config,
        num_speakers,
        directory,
        duration_us,
        timeout,
        Invocation::Standalone,
        cancelled,
        &|_| {},
    )
}

enum Invocation {
    Standalone,
    Worker,
}

pub fn run_track_observed(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    directory: &Path,
    duration_us: i64,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<Vec<Segment>>, String> {
    run(
        config,
        num_speakers,
        directory,
        duration_us,
        timeout,
        Invocation::Worker,
        cancelled,
        progress,
    )
}

fn run(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    directory: &Path,
    duration_us: i64,
    timeout: Duration,
    invocation: Invocation,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<Vec<Segment>>, String> {
    match run_track_inner(
        config,
        num_speakers,
        directory,
        duration_us,
        timeout,
        invocation,
        cancelled,
        progress,
    ) {
        Err(_) if cancelled() => Ok(None),
        result => result,
    }
}

fn run_track_inner(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    directory: &Path,
    duration_us: i64,
    timeout: Duration,
    invocation: Invocation,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<Vec<Segment>>, String> {
    if cancelled() {
        return Ok(None);
    }
    config.validate(num_speakers)?;
    config.verify(cancelled)?;
    let watched: Vec<StableFile> = config
        .files()
        .into_iter()
        .map(StableFile::watch)
        .collect::<Result<_, _>>()?;
    let directory = directory.canonicalize().map_err(|e| e.to_string())?;
    let input = crate::transcription::input::Input::load(&directory, cancelled)?;
    if input.frames() > i32::MAX as u64
        || ((input.frames() * 1_000_000 / 16000) as i64 - duration_us).abs() > 100
    {
        return Err("話者分離の入力範囲が不正です".into());
    }
    if matches!(invocation, Invocation::Standalone) {
        let mut file = File::open(&input.proof.path).map_err(|e| e.to_string())?;
        let layout = mon_media::audio::wave::inspect(&mut file, input.proof.size)?;
        if input.first_frame != 0 || input.end_frame != layout.frames {
            return Err("通常版sherpa-onnx CLIの動作確認には音声ファイル全体が必要です".into());
        }
    }
    let wav = input.proof.path.clone();
    let stdout_path = directory.join("stdout.log");
    let stderr_path = directory.join("stderr.log");
    let stdout = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stdout_path)
        .map_err(|e| e.to_string())?;
    let stderr = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stderr_path)
        .map_err(|e| e.to_string())?;
    let _log_capture =
        crate::internal_logs::watch_engine(&directory, &["stderr.log"], "diarization");
    let mut launch = OwnedCommand::for_purpose(
        &config.executable.path,
        mon_native::process::Purpose::Diarization,
    )?;
    let command = &mut launch.command;
    command
        // No inherited preload/library overrides, credentials, or locale can
        // redirect the declared native runtime or alter its text protocol.
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .arg(format!(
            "--segmentation.pyannote-model={}",
            config.segmentation_model.path.display()
        ))
        .arg(format!(
            "--embedding.model={}",
            config.embedding_model.path.display()
        ))
        .arg(format!("--segmentation.num-threads={}", config.threads))
        .arg(format!("--embedding.num-threads={}", config.threads))
        .args([
            "--segmentation.provider=cpu",
            "--embedding.provider=cpu",
            "--segmentation.debug=false",
            "--embedding.debug=false",
        ])
        .arg(format!(
            "--clustering.num-clusters={}",
            num_speakers.map_or(-1, |n| n as i32)
        ))
        .arg(format!(
            "--clustering.cluster-threshold={}",
            decimal(if config.cluster_threshold_milli == 0 {
                500
            } else {
                config.cluster_threshold_milli
            })
        ))
        .arg("--clustering.compute-confidence=false")
        .arg(format!(
            "--segmentation.pyannote-window-shift-ratio={}",
            decimal(config.window_shift_milli)
        ))
        .arg(format!(
            "--min-duration-on={}",
            decimal(if config.min_duration_on_ms == 0 {
                300
            } else {
                config.min_duration_on_ms
            })
        ))
        .arg(format!(
            "--min-duration-off={}",
            decimal(if config.min_duration_off_ms == 0 {
                500
            } else {
                config.min_duration_off_ms
            })
        ))
        .arg(&wav);
    if matches!(invocation, Invocation::Worker) {
        command
            .arg("--mon-first-frame")
            .arg(input.first_frame.to_string())
            .arg("--mon-end-frame")
            .arg(input.end_frame.to_string());
    }
    if crate::local_engine::resident::enabled() {
        let libraries: Vec<_> = config
            .runtime_libraries
            .iter()
            .filter(|f| {
                f.path.file_name().is_some_and(|n| {
                    n == if cfg!(windows) {
                        "sherpa-onnx-c-api.dll"
                    } else {
                        "libsherpa-onnx-c-api.dylib"
                    }
                })
            })
            .collect();
        if libraries.len() != 1 {
            return Err("話者分離用C APIランタイムがありません".into());
        }
        command.arg("--library").arg(&libraries[0].path);
    }
    crate::local_engine::native_environment(command);
    let mut child = crate::local_engine::resident::Run::spawn(
        &mut launch,
        "sherpa",
        &directory,
        "stdout.log",
        "stderr.log",
    )
    .map_err(|e| format!("sherpa-onnxを起動できません: {e}"))?;
    let check_log_limits = || -> Result<(), String> {
        for (path, limit) in [
            (&stdout_path, MAX_OUTPUT_BYTES),
            (&stderr_path, MAX_LOG_BYTES),
        ] {
            if path.metadata().map_err(|e| e.to_string())?.len() > limit {
                return Err("話者分離ログが上限を超えました".into());
            }
        }
        Ok(())
    };
    let mut progress_file = File::open(&stderr_path).ok();
    let mut log_progress = progress::LogProgress::default();
    progress(0);
    let started = Instant::now();
    loop {
        if cancelled() {
            return Ok(None);
        }
        if PROCESS_POLICY.expired(started.elapsed(), Some(timeout)) {
            return Err("話者分離が制限時間を超えました".into());
        }
        check_log_limits()?;
        if let Some(file) = &mut progress_file {
            log_progress.poll(file, progress);
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|e| failure_detail(&stderr_path, &e.to_string()))?
        {
            // The engine can append its final bytes between the preceding
            // size check and exit. Enforce both limits before accepting status.
            check_log_limits()?;
            if !status.success() {
                return Err(failure_detail(
                    &stderr_path,
                    &format!("sherpa-onnxが失敗しました: {status}"),
                ));
            }
            if let Some(file) = &mut progress_file {
                log_progress.poll(file, progress);
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if cancelled() {
        return Ok(None);
    }
    for file in &watched {
        file.verify()?;
    }
    config.verify(cancelled)?;
    input.verify(cancelled)?;
    let mut bytes = Vec::new();
    let file = File::open(&stdout_path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file()
        || stdout_path.canonicalize().map_err(|e| e.to_string())? != stdout_path
    {
        return Err("話者分離出力が通常ファイルではありません".into());
    }
    file.take(MAX_OUTPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(Some(parse_output(
        &bytes,
        config,
        num_speakers,
        duration_us,
    )?))
}

pub(super) fn failure_detail(stderr: &Path, error: &str) -> String {
    let log = std::fs::File::open(stderr)
        .ok()
        .and_then(|f| {
            let mut text = String::new();
            f.take(MAX_LOG_BYTES)
                .read_to_string(&mut text)
                .ok()
                .map(|_| text)
        })
        .unwrap_or_default();
    let combined = format!("{error} {log}").to_ascii_lowercase();
    if [
        "bad_alloc",
        "out of memory",
        "failed to allocate memory",
        "not enough memory",
        "memory allocation failed",
    ]
    .iter()
    .any(|s| combined.contains(s))
    {
        return "話者分離に必要なメモリを確保できませんでした。会議全体の処理を停止しました。元音声と保存済みの本文は保持しています".into();
    }
    format!("会議全体の話者分離を完了できませんでした: {error}")
}

#[cfg(test)]
mod tests;
