//! MONワーカーの全体入力モードを検証するアダプター。

use super::asr::Segment;
use super::continuous::{self, Attempt, Event, Mode};
use super::vad::VadOptions;
use crate::local_engine::{Fingerprint, OwnedCommand, StableFile};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    num::NonZeroU64,
    path::Path,
    process::Stdio,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PROTOCOL: u32 = 1;
const CAPABILITY: &str = "whisper_whole_input_v1";
const DEVICE_CAPABILITY: &str = "whisper_whole_input_device_v1";
const RESULT_VERSION: u32 = 1;
const MAX_REQUEST: usize = 64 * 1024 + 1;
const MAX_EVENT: usize = 4 * 1024;
pub(super) const MAX_FRAMES: u64 = 2 * 3600 * 16_000;
pub(super) const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
pub(super) const MAX_PROBE_FRAMES: u64 = 60 * 16_000;
pub(super) const DEVICE_HEADROOM: u64 = 1024 * 1024 * 1024;
const MAX_LOG: u64 = 128 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(5);
const CANCEL_GRACE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Backend {
    Cpu,
    Metal,
    Vulkan,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Device {
    Metal {
        registry_id: String,
        os_build: String,
    },
    Vulkan {
        vendor_id: u32,
        device_id: u32,
        driver_id: u32,
        driver_version: u32,
        device_uuid: String,
        driver_uuid: String,
    },
}

impl Device {
    pub(super) fn matches(&self, backend: Backend) -> bool {
        let uuid = |value: &str| {
            value.len() == 32
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && value.bytes().any(|b| b != b'0')
        };
        match self {
            Self::Metal {
                registry_id,
                os_build,
            } => {
                backend == Backend::Metal
                    && registry_id
                        .parse::<u64>()
                        .is_ok_and(|n| n > 0 && n.to_string() == *registry_id)
                    && (1..=63).contains(&os_build.len())
                    && os_build.bytes().all(|b| b.is_ascii_alphanumeric())
            }
            Self::Vulkan {
                vendor_id,
                driver_id,
                driver_version,
                device_uuid,
                driver_uuid,
                ..
            } => {
                backend == Backend::Vulkan
                    && *vendor_id != 0
                    && *driver_id != 0
                    && *driver_version != 0
                    && uuid(device_uuid)
                    && uuid(driver_uuid)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum DeviceCheck<'a> {
    Legacy,
    Measure,
    Require(&'a Device),
}

impl DeviceCheck<'_> {
    fn enabled(self) -> bool {
        !matches!(self, Self::Legacy)
    }
}

pub(super) struct DeviceEvidence {
    pub device: Device,
    pub available_bytes: u64,
}

pub(super) struct Request<'a> {
    pub worker: &'a Fingerprint,
    pub model: &'a Fingerprint,
    pub audio: &'a Fingerprint,
    pub directory: &'a Path,
    pub input_frames: NonZeroU64,
    pub max_output_bytes: NonZeroU64,
    pub threads: u32,
    pub backend: Backend,
    pub device: DeviceCheck<'a>,
    pub vad: Option<(&'a Fingerprint, VadOptions)>,
    pub load_timeout: Duration,
    pub inference_timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Progress {
    LoadingModel,
    ReadingAudio(u64),
    Preprocessing,
    Decoding(u8),
}

pub(super) struct ResultFile {
    pub segments: Vec<Segment>,
    pub sha256: String,
    pub device: Option<DeviceEvidence>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Vad<'a> {
    model_path: &'a Path,
    threshold_milli: u32,
    min_speech_duration_ms: u32,
    min_silence_duration_ms: u32,
    max_speech_duration_s: u32,
    speech_pad_ms: u32,
    samples_overlap_ms: u32,
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Command<'a> {
    Init {
        protocol: u32,
        attempt_id: Uuid,
        mode: &'static str,
    },
    Infer {
        protocol: u32,
        attempt_id: Uuid,
        input_path: &'a Path,
        input_frames: u64,
        model_path: &'a Path,
        expected_backend: Backend,
        #[serde(skip_serializing_if = "Option::is_none")]
        expected_device: Option<Option<&'a Device>>,
        threads: u32,
        vad: Option<Vad<'a>>,
        max_output_bytes: u64,
    },
    Cancel {
        protocol: u32,
        attempt_id: Uuid,
    },
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Phase {
    LoadingModel,
    ReadingAudio,
    Preprocessing,
    Decoding,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum WorkerError {
    InvalidProtocol,
    InvalidInput,
    BackendUnavailable,
    InferenceFailed,
    InvalidOutput,
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Reply {
    Ready {
        protocol: u32,
        attempt_id: Uuid,
        capability: String,
        result_schema_version: u32,
    },
    BackendReady {
        protocol: u32,
        attempt_id: Uuid,
        backend: Backend,
        #[serde(default, deserialize_with = "some")]
        device: Option<Device>,
        #[serde(default, deserialize_with = "some")]
        available_bytes: Option<u64>,
    },
    Progress {
        protocol: u32,
        attempt_id: Uuid,
        phase: Phase,
        #[serde(default, deserialize_with = "some")]
        read_frames: Option<u64>,
        #[serde(default, deserialize_with = "some")]
        percent: Option<u8>,
    },
    Finished {
        protocol: u32,
        attempt_id: Uuid,
        consumed_input_frames: u64,
        output_bytes: u64,
        backend: Backend,
    },
    Cancelled {
        protocol: u32,
        attempt_id: Uuid,
    },
    Failed {
        protocol: u32,
        attempt_id: Uuid,
        code: WorkerError,
    },
}

fn some<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

impl Reply {
    fn identity(&self) -> (u32, Uuid) {
        match self {
            Self::Ready {
                protocol,
                attempt_id,
                ..
            }
            | Self::BackendReady {
                protocol,
                attempt_id,
                ..
            }
            | Self::Progress {
                protocol,
                attempt_id,
                ..
            }
            | Self::Finished {
                protocol,
                attempt_id,
                ..
            }
            | Self::Cancelled {
                protocol,
                attempt_id,
            }
            | Self::Failed {
                protocol,
                attempt_id,
                ..
            } => (*protocol, *attempt_id),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawFile {
    schema_version: u32,
    attempt_id: Uuid,
    input_frames: u64,
    backend: Backend,
    segments: Vec<RawSegment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawSegment {
    start_us: i64,
    end_us: i64,
    text: String,
}

fn protocol_error() -> String {
    "全体入力ワーカーの応答が不正です".into()
}

fn read_reply(input: &mut impl BufRead) -> Result<Option<Reply>, String> {
    let mut line = Vec::new();
    if input
        .take(MAX_EVENT as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|error| error.to_string())?
        == 0
    {
        return Ok(None);
    }
    if line.len() > MAX_EVENT || line.pop() != Some(b'\n') {
        return Err(protocol_error());
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|_| protocol_error())
}

fn send(output: &SyncSender<Vec<u8>>, command: Command<'_>) -> Result<(), String> {
    let mut line = serde_json::to_vec(&command).map_err(|_| protocol_error())?;
    line.push(b'\n');
    if line.len() > MAX_REQUEST {
        return Err("全体入力ワーカーの要求が大きすぎます".into());
    }
    output
        .try_send(line)
        .map_err(|_| "全体入力ワーカーに要求を渡せません".into())
}

impl Request<'_> {
    #[cfg(test)]
    fn attempt(&self) -> Attempt {
        Attempt::new(
            Mode::WhisperWholeInput,
            self.input_frames,
            self.max_output_bytes,
        )
    }

    fn validate(&self, cancelled: &impl Fn() -> bool) -> Result<Vec<StableFile>, String> {
        if !(1..=64).contains(&self.threads)
            || self.input_frames.get() > MAX_FRAMES
            || self.max_output_bytes.get() > MAX_OUTPUT
            || self.load_timeout.is_zero()
            || self.inference_timeout.is_zero()
            || !self.directory.is_absolute()
            || self
                .directory
                .canonicalize()
                .map_err(|error| error.to_string())?
                != self.directory
            || std::fs::read_dir(self.directory)
                .map_err(|error| error.to_string())?
                .next()
                .is_some()
        {
            return Err("全体入力の上限・設定または試行ディレクトリが不正です".into());
        }
        if let Some((_, options)) = self.vad {
            options.validate()?;
            if !options.enabled {
                return Err("無効なVAD設定が全体入力に渡されました".into());
            }
        }
        let proofs = [self.worker, self.model, self.audio]
            .into_iter()
            .chain(self.vad.map(|(model, _)| model));
        let watched = proofs
            .map(|proof| {
                let watched = StableFile::watch(proof)?;
                proof.verify(cancelled)?;
                watched.verify()?;
                Ok(watched)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut audio = File::open(&self.audio.path).map_err(|error| error.to_string())?;
        let frames = crate::audio::wave::inspect(&mut audio, self.audio.size)?.frames;
        let expected = self.input_frames.get();
        if match self.device {
            DeviceCheck::Measure => expected > MAX_PROBE_FRAMES || frames < expected,
            _ => frames != expected,
        } {
            return Err("全体入力のWAVと固定フレーム数が一致しません".into());
        }
        Ok(watched)
    }

    fn infer(&self, attempt_id: Uuid) -> Command<'_> {
        Command::Infer {
            protocol: PROTOCOL,
            attempt_id,
            input_path: &self.audio.path,
            input_frames: self.input_frames.get(),
            model_path: &self.model.path,
            expected_backend: self.backend,
            expected_device: match self.device {
                DeviceCheck::Legacy => None,
                DeviceCheck::Measure => Some(None),
                DeviceCheck::Require(device) => Some(Some(device)),
            },
            threads: self.threads,
            max_output_bytes: self.max_output_bytes.get(),
            vad: self.vad.map(|(model, options)| Vad {
                model_path: &model.path,
                threshold_milli: options.threshold_milli,
                min_speech_duration_ms: options.min_speech_duration_ms,
                min_silence_duration_ms: options.min_silence_duration_ms,
                max_speech_duration_s: options.max_speech_duration_s,
                speech_pad_ms: options.speech_pad_ms,
                samples_overlap_ms: options.samples_overlap_ms,
            }),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Starting,
    Ready,
    Loading,
    BackendReady,
    Reading(u64),
    Preprocessing,
    Decoding(u8),
}

enum Terminal {
    Finished(u64),
    Cancelled,
    Failed(WorkerError),
}

fn advance(
    stage: Stage,
    phase: Phase,
    frames: Option<u64>,
    percent: Option<u8>,
    input_frames: u64,
) -> Result<(Stage, Progress, continuous::Progress), String> {
    match (stage, phase, frames, percent) {
        (Stage::Ready, Phase::LoadingModel, None, None) => Ok((
            Stage::Loading,
            Progress::LoadingModel,
            continuous::Progress::Preparing,
        )),
        (Stage::BackendReady, Phase::ReadingAudio, Some(0), None) => Ok((
            Stage::Reading(0),
            Progress::ReadingAudio(0),
            continuous::Progress::InputFrames(0),
        )),
        (Stage::Reading(before), Phase::ReadingAudio, Some(next), None) if next > before => Ok((
            Stage::Reading(next),
            Progress::ReadingAudio(next),
            continuous::Progress::InputFrames(next),
        )),
        (Stage::Reading(read), Phase::Preprocessing, None, None) if read == input_frames => Ok((
            Stage::Preprocessing,
            Progress::Preprocessing,
            continuous::Progress::Preparing,
        )),
        (Stage::Preprocessing, Phase::Decoding, None, Some(next)) => Ok((
            Stage::Decoding(next),
            Progress::Decoding(next),
            continuous::Progress::WhisperDecodePercent(next),
        )),
        (Stage::Decoding(before), Phase::Decoding, None, Some(next)) if next > before => Ok((
            Stage::Decoding(next),
            Progress::Decoding(next),
            continuous::Progress::WhisperDecodePercent(next),
        )),
        _ => Err(protocol_error()),
    }
}

fn result_file(
    request: &Request<'_>,
    result_directory: &Path,
    id: Uuid,
    size: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<ResultFile, String> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let path = result_directory.join("result.json");
    let metadata = crate::native_fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
    if metadata.uid() != crate::native_fs::current_owner()?
        || metadata.nlink() != 1
        || metadata.len() != size
    {
        return Err("全体入力結果の実体と通知が一致しません".into());
    }
    let bytes = crate::restored_processing::read_local(&path, size, cancelled)?;
    let result: RawFile = serde_json::from_slice(&bytes).map_err(|_| protocol_error())?;
    if result.schema_version != RESULT_VERSION
        || result.attempt_id != id
        || result.input_frames != request.input_frames.get()
        || result.backend != request.backend
        || result.segments.len() > 100_000
        || bytes.len() as u64 != size
    {
        return Err("全体入力結果と固定条件が一致しません".into());
    }
    let duration = (request.input_frames.get() * 1_000_000 / 16_000) as i64;
    let count = result.segments.len();
    let mut previous = 0;
    let mut segments = Vec::new();
    for (index, raw) in result.segments.into_iter().enumerate() {
        let terminal_padding =
            index + 1 == count && raw.end_us.saturating_sub(raw.start_us) <= 30_000_000;
        if raw.start_us < previous
            || raw.start_us >= duration
            || raw.end_us <= raw.start_us
            || (raw.end_us > duration + 100_000 && !terminal_padding)
            || raw.text.chars().count() > 20_000
        {
            return Err("全体入力結果の時刻または本文が不正です".into());
        }
        previous = raw.start_us;
        let text = raw.text.trim();
        if !text.is_empty() {
            segments.push(Segment {
                start_us: raw.start_us,
                end_us: raw.end_us.min(duration),
                text: text.into(),
            });
        }
    }
    Ok(ResultFile {
        segments,
        sha256: mon_core::hash::sha256_hex(bytes),
        device: None,
    })
}

fn receive_events(
    request: &Request<'_>,
    attempt: &mut Attempt,
    messages: &Receiver<Result<Option<Reply>, String>>,
    mut output: Option<SyncSender<Vec<u8>>>,
    child: &mut std::process::Child,
    log: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress) -> Result<(), String>,
) -> Result<Option<(u64, Option<DeviceEvidence>)>, String> {
    let mut stage = Stage::Starting;
    let mut terminal = None;
    let mut eof = false;
    let mut started = Instant::now();
    let mut cancel_at = None;
    let mut device_evidence = None;
    loop {
        if cancel_at.is_none() && cancelled() {
            attempt.request_cancel();
            cancel_at = Some(Instant::now());
            if let Some(output) = &output {
                let _ = send(
                    output,
                    Command::Cancel {
                        protocol: PROTOCOL,
                        attempt_id: attempt.id,
                    },
                );
            }
        }
        if let Some(at) = cancel_at {
            if at.elapsed() >= CANCEL_GRACE {
                // 呼出し元が所有プロセスを終了・回収してから結果を返す。
                return Ok(None);
            }
        } else {
            let limit = match stage {
                Stage::Starting => HANDSHAKE,
                Stage::Ready | Stage::Loading => request.load_timeout,
                _ => request.inference_timeout,
            };
            if started.elapsed() >= limit {
                return Err("全体入力ワーカーの処理期限を超えました".into());
            }
        }
        if log.metadata().map_err(|error| error.to_string())?.len() > MAX_LOG {
            return Err("全体入力ワーカーの診断が容量を超えました".into());
        }
        if eof {
            if let Some(exit) = child.try_wait().map_err(|error| error.to_string())? {
                if cancel_at.is_some() {
                    return Ok(None);
                }
                return match terminal {
                    Some(Terminal::Finished(size)) if exit.success() => {
                        Ok(Some((size, device_evidence)))
                    }
                    Some(Terminal::Failed(code)) => {
                        Err(format!("全体入力ワーカーが失敗しました（{code:?}）"))
                    }
                    _ => Err(protocol_error()),
                };
            }
            thread::sleep(POLL);
            continue;
        }
        let reply = match messages.recv_timeout(POLL) {
            Ok(reply) => reply?,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(protocol_error()),
        };
        let Some(reply) = reply else {
            eof = true;
            output.take();
            continue;
        };
        if reply.identity() != (PROTOCOL, attempt.id) || terminal.is_some() {
            return Err(protocol_error());
        }
        match reply {
            Reply::Cancelled { .. } => {
                attempt
                    .validate(attempt.id, Event::Cancelled)
                    .map_err(|_| protocol_error())?;
                terminal = Some(Terminal::Cancelled);
            }
            Reply::Finished { .. } | Reply::Failed { .. } if cancel_at.is_some() => {
                terminal = Some(Terminal::Cancelled);
            }
            _ if cancel_at.is_some() => continue,
            Reply::Ready {
                capability,
                result_schema_version,
                ..
            } if stage == Stage::Starting
                && capability
                    == if request.device.enabled() {
                        DEVICE_CAPABILITY
                    } else {
                        CAPABILITY
                    }
                && result_schema_version == RESULT_VERSION =>
            {
                send(
                    output.as_ref().ok_or_else(protocol_error)?,
                    request.infer(attempt.id),
                )?;
                stage = Stage::Ready;
                started = Instant::now();
            }
            Reply::BackendReady {
                backend,
                device,
                available_bytes,
                ..
            } if stage == Stage::Loading && backend == request.backend => {
                device_evidence = match (request.device, device, available_bytes) {
                    (DeviceCheck::Legacy, None, None) => None,
                    (check, Some(device), Some(available_bytes))
                        if check.enabled() && device.matches(backend) =>
                    {
                        if let DeviceCheck::Require(expected) = check {
                            if *expected != device {
                                return Err(
                                    "準備したGPU・ドライバーと実際の選択が一致しません".into()
                                );
                            }
                            if available_bytes < DEVICE_HEADROOM {
                                return Err(
                                    "Whisper 全体入力に使えるGPUメモリが不足しています".into()
                                );
                            }
                        }
                        Some(DeviceEvidence {
                            device,
                            available_bytes,
                        })
                    }
                    _ => return Err(protocol_error()),
                };
                stage = Stage::BackendReady;
                started = Instant::now();
            }
            Reply::Progress {
                phase,
                read_frames,
                percent,
                ..
            } => {
                let (next, observation, measured) = advance(
                    stage,
                    phase,
                    read_frames,
                    percent,
                    request.input_frames.get(),
                )?;
                attempt
                    .validate(attempt.id, Event::Progress(measured))
                    .map_err(|_| protocol_error())?;
                stage = next;
                progress(observation)?;
            }
            Reply::Finished {
                consumed_input_frames,
                output_bytes,
                backend,
                ..
            } if matches!(stage, Stage::Preprocessing | Stage::Decoding(_))
                && backend == request.backend =>
            {
                attempt
                    .validate(
                        attempt.id,
                        Event::Finished {
                            consumed_input_frames,
                            output_bytes,
                        },
                    )
                    .map_err(|_| protocol_error())?;
                terminal = Some(Terminal::Finished(output_bytes));
            }
            Reply::Failed { code, .. } => terminal = Some(Terminal::Failed(code)),
            _ => return Err(protocol_error()),
        }
        if terminal.is_some() {
            output.take();
        }
    }
}

pub(super) fn run(
    request: &Request<'_>,
    attempt: Attempt,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress) -> Result<(), String>,
) -> Result<Option<ResultFile>, String> {
    if attempt.mode != Mode::WhisperWholeInput
        || attempt.input_frames != request.input_frames
        || attempt.max_output_bytes != request.max_output_bytes
    {
        return Err(protocol_error());
    }
    if cancelled() {
        return Ok(None);
    }
    let watched = match request.validate(&cancelled) {
        Ok(watched) => watched,
        Err(_) if cancelled() => return Ok(None),
        Err(error) => return Err(error),
    };
    // 全体入力ワーカーとの既存の契約では、起動ディレクトリに結果を出す。
    // Store で仮想化された一時パスを実パスに展開すると長くなるため、起動には元の表記を使う。
    let stage = tempfile::Builder::new()
        .prefix("mon-whisper-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let result = run_worker(request, stage.path(), attempt, watched, cancelled, progress);
    let cleanup = stage.close().map_err(|error| error.to_string());
    result.and_then(|output| cleanup.map(|()| output))
}

fn run_worker(
    request: &Request<'_>,
    result_directory: &Path,
    mut attempt: Attempt,
    watched: Vec<StableFile>,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress) -> Result<(), String>,
) -> Result<Option<ResultFile>, String> {
    let launch_directory =
        std::path::absolute(result_directory).map_err(|error| error.to_string())?;
    let result_directory = launch_directory
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let log = request.directory.join("worker.log");
    let stderr = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&log)
        .map_err(|error| error.to_string())?;
    let mut launch = OwnedCommand::new(&request.worker.path)?;
    launch
        .command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "en_US.UTF-8")
        .current_dir(&launch_directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .arg("--mon-whisper-whole-v1");
    crate::local_engine::native_environment(&mut launch.command);
    let mut child = launch.spawn().map_err(|error| error.to_string())?;
    let mut stdin = child.child.stdin.take().ok_or_else(protocol_error)?;
    let mut stdout = BufReader::new(child.child.stdout.take().ok_or_else(protocol_error)?);
    let (requests, queued) = mpsc::sync_channel::<Vec<u8>>(2);
    let (replies, messages) = mpsc::sync_channel(16);
    send(
        &requests,
        Command::Init {
            protocol: PROTOCOL,
            attempt_id: attempt.id,
            mode: if request.device.enabled() {
                "whisperWholeInputDevice"
            } else {
                "whisperWholeInput"
            },
        },
    )?;

    let writer = thread::spawn(move || {
        while let Ok(line) = queued.recv() {
            if stdin.write_all(&line).is_err() {
                break;
            }
        }
    });
    let reader = thread::spawn(move || loop {
        let reply = read_reply(&mut stdout);
        let finished = !matches!(&reply, Ok(Some(_)));
        if replies.send(reply).is_err() || finished {
            break;
        }
    });
    let received = receive_events(
        request,
        &mut attempt,
        &messages,
        Some(requests),
        &mut child.child,
        &log,
        cancelled,
        progress,
    );
    drop(messages);
    drop(child);
    writer.join().map_err(|_| protocol_error())?;
    reader.join().map_err(|_| protocol_error())?;
    let Some((size, device)) = received? else {
        return Ok(None);
    };
    if cancelled() {
        return Ok(None);
    }
    for file in watched {
        file.verify()?;
    }
    let result = result_file(request, &result_directory, attempt.id, size, &cancelled);
    if cancelled() {
        return Ok(None);
    }
    result.map(|mut result| {
        result.device = device;
        Some(result)
    })
}

#[cfg(test)]
mod tests;
