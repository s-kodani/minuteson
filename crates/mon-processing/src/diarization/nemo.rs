//! NeMo-Speech.cpp for end-to-end diarization models. `mon-diarization-helper`
//! calls the engine's C API in its own process, reads one complete WAV, reports
//! progress and prints RTTM. The GPU runs first; when that process fails, the
//! CPU gets one attempt. Cancellation, time limits, log limits and invalid
//! output never switch devices.
use super::sherpa::{self, progress::LogProgress, Segment, SherpaConfig};
use crate::local_engine::{Fingerprint, OwnedCommand, StableFile};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeSet, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

const PROCESS_POLICY: mon_native::process::Policy =
    mon_native::process::Purpose::Diarization.policy();
const MAX_OUTPUT_BYTES: u64 = PROCESS_POLICY.stdout_bytes;
const MAX_LOG_BYTES: u64 = PROCESS_POLICY.stderr_bytes;
const PRESET: &str = "v3-offline";
const RECORDING_ID: &str = "mon";
// Speech that reaches the end of the audio is reported up to one 10 ms frame
// past it. Allow one 80 ms model frame; stored ends are clamped to the audio.
const TERMINAL_TOLERANCE_US: i64 = 100_000;
// How much of a failed GPU run's standard error the internal log keeps.
const FAILURE_SUMMARY_BYTES: u64 = 2048;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    Vulkan,
    Metal,
    Cpu,
}
impl Device {
    /// The GPU API of this build's engine. The only difference between the
    /// operating systems.
    pub const GPU: Self = if cfg!(target_os = "macos") {
        Self::Metal
    } else {
        Self::Vulkan
    };
    /// The helper's argument. The engine library picks its first GPU.
    fn argument(self) -> &'static str {
        match self {
            Self::Vulkan | Self::Metal => "gpu",
            Self::Cpu => "cpu",
        }
    }
}

/// How a saved result was actually produced.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Provenance {
    pub preset: String,
    pub device: Device,
    /// The GPU attempt failed and the CPU produced this result.
    pub gpu_fallback: bool,
}
impl Provenance {
    pub fn validate(&self) -> Result<(), String> {
        if self.preset != PRESET || self.gpu_fallback && self.device != Device::Cpu {
            return Err("話者分離の実行記録が不正です".into());
        }
        Ok(())
    }
}

/// Which devices to try, each with its own time limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub gpu: Option<Duration>,
    pub cpu: Duration,
}
impl Plan {
    /// A meeting job. The CPU is several times slower than the GPU and has its
    /// own limit, so a GPU attempt that failed late does not consume it.
    pub fn for_audio(duration_us: i64) -> Self {
        let audio = Duration::from_micros(duration_us.max(0) as u64);
        let longest = PROCESS_POLICY
            .timeout()
            .unwrap_or(Duration::from_secs(24 * 3600));
        Self {
            gpu: Some((Duration::from_secs(600) + audio).min(longest)),
            cpu: (Duration::from_secs(1800) + audio * 4).min(longest),
        }
    }
    /// The installation check: no GPU driver is needed to prove the files work.
    pub fn cpu_only(timeout: Duration) -> Self {
        Self {
            gpu: None,
            cpu: timeout,
        }
    }
}

// Decode seconds with up to six decimals without floating-point drift.
fn seconds_us(value: &str) -> Option<i64> {
    let (seconds, fraction) = value.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(seconds) || !digits(fraction) || fraction.len() > 6 {
        return None;
    }
    let scale = 10_i64.pow(6 - fraction.len() as u32);
    seconds
        .parse::<i64>()
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(fraction.parse::<i64>().ok()? * scale)
}

/// Read the engine's RTTM. Labels become consecutive numbers from zero in the
/// order of the engine's own numbering. No output means no speech was found.
pub fn parse_output(
    bytes: &[u8],
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    duration_us: i64,
) -> Result<Vec<Segment>, String> {
    sherpa::check_fixed_input(config, num_speakers)?;
    let limit = config.descriptor()?.max_detected_speakers;
    if bytes.len() as u64 > MAX_OUTPUT_BYTES || duration_us <= 0 {
        return Err("話者分離出力のサイズまたは音声時間が不正です".into());
    }
    let output = std::str::from_utf8(bytes).map_err(|_| "話者分離出力がUTF-8ではありません")?;
    let mut rows = Vec::new();
    for line in output.lines() {
        if rows.len() >= sherpa::MAX_SEGMENTS {
            return Err("話者区間数が上限を超えました".into());
        }
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        let [kind, recording, channel, start, length, na1, na2, name, na3, na4] = fields[..] else {
            return Err("話者区間の出力形式が不正です".into());
        };
        if kind != "SPEAKER"
            || recording != RECORDING_ID
            || channel != "1"
            || [na1, na2, na3, na4].iter().any(|v| *v != "<NA>")
        {
            return Err("話者区間の出力形式が不正です".into());
        }
        let label = name
            .strip_prefix("speaker_")
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or("話者ラベルが不正です")?;
        let (Some(start_us), Some(length_us)) = (seconds_us(start), seconds_us(length)) else {
            return Err("話者区間の時刻形式が不正です".into());
        };
        let end_us = start_us
            .checked_add(length_us)
            .ok_or("話者区間の時刻が範囲外です")?;
        if start_us >= duration_us
            || length_us <= 0
            || end_us > duration_us.saturating_add(TERMINAL_TOLERANCE_US)
        {
            return Err("話者区間の時刻・順序・人数が不正です".into());
        }
        rows.push((start_us, end_us.min(duration_us), label));
    }
    let labels: Vec<u32> = rows
        .iter()
        .map(|row| row.2)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if labels.len() > limit as usize {
        return Err(format!(
            "検出した話者がこのモデルの上限（{limit}人）を超えたため、話者分離結果を保存しませんでした。保存済み音声と本文は保持しています"
        ));
    }
    // The engine groups rows by speaker or time depending on the version.
    rows.sort_unstable();
    let mut seen = HashSet::new();
    if !rows.iter().all(|row| seen.insert(*row)) {
        return Err("話者区間が重複しています".into());
    }
    let segments: Vec<_> = rows
        .into_iter()
        .map(|(start_us, end_us, label)| Segment {
            start_us,
            end_us,
            speaker: labels.binary_search(&label).unwrap_or_default() as u32,
        })
        .collect();
    sherpa::validate_saved_segments(&segments, num_speakers, duration_us)?;
    Ok(segments)
}

/// Run over the complete WAV that `directory` describes. `directory` receives
/// `stdout.log` and `stderr.log` of the attempt that succeeded or failed last.
/// `progress` receives hundredths of a percent and never goes backwards.
pub fn run_track(
    config: &SherpaConfig,
    helper: &Path,
    directory: &Path,
    duration_us: i64,
    plan: Plan,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<(Vec<Segment>, Provenance)>, String> {
    match run_inner(
        config,
        helper,
        directory,
        duration_us,
        plan,
        cancelled,
        progress,
    ) {
        Err(_) if cancelled() => Ok(None),
        result => result,
    }
}

/// A retry covers only what is left of the bar: after a GPU attempt that
/// reached `base`, the CPU's 0..100% fills `base`..100%.
fn retry_progress(base: u32, value: u32) -> u32 {
    base + (u64::from(value) * u64::from(10_000 - base) / 10_000) as u32
}

fn run_inner(
    config: &SherpaConfig,
    helper: &Path,
    directory: &Path,
    duration_us: i64,
    plan: Plan,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<(Vec<Segment>, Provenance)>, String> {
    if cancelled() {
        return Ok(None);
    }
    config.validate(None)?;
    config.verify(cancelled)?;
    let helper = Fingerprint::capture(helper, cancelled)?;
    let watched: Vec<StableFile> = config
        .files()
        .into_iter()
        .chain([&helper])
        .map(StableFile::watch)
        .collect::<Result<_, _>>()?;
    let directory = directory.canonicalize().map_err(|e| e.to_string())?;
    let input = crate::transcription::input::Input::load(&directory, cancelled)?;
    if input.frames() > i32::MAX as u64
        || ((input.frames() * 1_000_000 / 16000) as i64 - duration_us).abs() > 100
    {
        return Err("話者分離の入力範囲が不正です".into());
    }
    // The helper always reads the whole file, so a partial range would silently
    // analyze other audio.
    let mut file = File::open(&input.proof.path).map_err(|e| e.to_string())?;
    let layout = mon_media::audio::wave::inspect(&mut file, input.proof.size)?;
    drop(file);
    if input.first_frame != 0 || input.end_frame != layout.frames {
        return Err("このモデルの話者分離には音声ファイル全体が必要です".into());
    }
    let mut fallback = false;
    let mut device = Device::Cpu;
    let mut finished = false;
    let shown = Cell::new(0);
    let report = |value: u32| {
        if value > shown.get() {
            shown.set(value);
            progress(value);
        }
    };
    if let Some(timeout) = plan.gpu {
        // Kept apart so that a CPU retry starts with fresh log files.
        let logs = directory.join("gpu");
        std::fs::create_dir(&logs).map_err(|e| e.to_string())?;
        let started = Instant::now();
        let Some(status) = attempt(
            config,
            &helper.path,
            Device::GPU,
            &input.proof.path,
            &logs,
            timeout,
            cancelled,
            &report,
        )?
        else {
            return Ok(None);
        };
        if status.success() {
            for name in ["stdout.log", "stderr.log"] {
                std::fs::rename(logs.join(name), directory.join(name))
                    .map_err(|e| e.to_string())?;
            }
            device = Device::GPU;
            finished = true;
        } else {
            fallback = true;
            record_gpu_failure(&logs.join("stderr.log"), status, started.elapsed());
        }
    }
    if !finished {
        let base = shown.get();
        let Some(status) = attempt(
            config,
            &helper.path,
            Device::Cpu,
            &input.proof.path,
            &directory,
            plan.cpu,
            cancelled,
            &|value| report(retry_progress(base, value)),
        )?
        else {
            return Ok(None);
        };
        if !status.success() {
            return Err(sherpa::failure_detail(
                &directory.join("stderr.log"),
                &format!("話者分離ヘルパーが失敗しました: {status}"),
            ));
        }
    }
    if cancelled() {
        return Ok(None);
    }
    for file in &watched {
        file.verify()?;
    }
    config.verify(cancelled)?;
    helper.verify(cancelled)?;
    input.verify(cancelled)?;
    let stdout_path = directory.join("stdout.log");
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
    let segments = parse_output(&bytes, config, None, duration_us)?;
    Ok(Some((
        segments,
        Provenance {
            preset: PRESET.into(),
            device,
            gpu_fallback: fallback,
        },
    )))
}

/// One helper process. `Ok(None)` is a cancellation; an exit status, successful
/// or not, means the process ended by itself within its limits.
#[allow(clippy::too_many_arguments)]
fn attempt(
    config: &SherpaConfig,
    helper: &Path,
    device: Device,
    wav: &Path,
    logs: &Path,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<ExitStatus>, String> {
    if cancelled() {
        return Ok(None);
    }
    let stdout_path = logs.join("stdout.log");
    let stderr_path = logs.join("stderr.log");
    let create = |path: &Path| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| e.to_string())
    };
    let stdout = create(&stdout_path)?;
    let stderr = create(&stderr_path)?;
    let _log_capture = crate::internal_logs::watch_engine(logs, &["stderr.log"], "diarization");
    let mut telemetry = File::open(&stderr_path).map_err(|e| e.to_string())?;
    let library = config
        .executable
        .as_ref()
        .ok_or("このモデルの実行に必要なライブラリがありません")?;
    let mut parser = LogProgress::default();
    let mut launch = OwnedCommand::for_purpose(helper, mon_native::process::Purpose::Diarization)?;
    let command = &mut launch.command;
    command
        .env_clear()
        .env("LC_ALL", "C")
        // The model is always an existing file, so nothing is downloaded. Keep
        // any cache of the engine inside the work folder anyway.
        .env("NEMO_SPEECH_MODEL_DIR", logs.join("model-cache"))
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .args(["--protocol-version", "1", "--library"])
        // The package's "executable" is the engine library the helper loads.
        .arg(&library.path)
        .arg("--model")
        .arg(&config.segmentation_model.path)
        .arg("--wave")
        .arg(wav)
        .args(["--device", device.argument()]);
    crate::local_engine::native_environment(command);
    let mut child = launch
        .spawn()
        .map_err(|e| format!("話者分離ヘルパーを起動できません: {e}"))?;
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
    let started = Instant::now();
    loop {
        if cancelled() {
            return Ok(None);
        }
        if PROCESS_POLICY.expired(started.elapsed(), Some(timeout)) {
            return Err("話者分離が制限時間を超えました".into());
        }
        check_log_limits()?;
        parser.poll(&mut telemetry, progress);
        if let Some(status) = child
            .child
            .try_wait()
            .map_err(|e| sherpa::failure_detail(&stderr_path, &e.to_string()))?
        {
            // The engine can append its final bytes between the preceding
            // size check and exit. Enforce both limits before accepting status.
            check_log_limits()?;
            parser.poll(&mut telemetry, progress);
            return Ok(Some(status));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn record_gpu_failure(stderr: &Path, status: ExitStatus, elapsed: Duration) {
    let summary = File::open(stderr)
        .and_then(|mut file| {
            let length = file.metadata()?.len();
            file.seek(SeekFrom::Start(
                length.saturating_sub(FAILURE_SUMMARY_BYTES),
            ))?;
            let mut bytes = Vec::new();
            file.take(FAILURE_SUMMARY_BYTES).read_to_end(&mut bytes)?;
            Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
        })
        .unwrap_or_default();
    crate::internal_logs::detail(
        crate::internal_logs::current_context("diarization"),
        "running",
        "warn",
        elapsed,
        &serde_json::json!({
            "event": "話者分離のGPU実行に失敗したためCPUに切り替え",
            "exitStatus": status.to_string(),
            "stderr": summary,
        })
        .to_string(),
    );
}

mod helper;
pub use helper::path as helper_path;

#[cfg(test)]
mod tests;
