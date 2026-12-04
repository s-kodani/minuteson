//! Local file import. Paths never become permanent analysis dependencies.
#[cfg(test)]
mod mp3;
#[cfg(target_os = "macos")]
use crate::local_engine::ManagedChild;
#[cfg(not(target_os = "macos"))]
use crate::local_engine::OwnedCommand;
use crate::local_engine::{Fingerprint, StableFile};
use crate::storage::{imports::ImportSnapshot, Storage};
use mon_media::import::check_cancelled;
pub(crate) use mon_media::import::{
    available_bytes, is_cancellation_error, AudioInfo, FileEvidence, ImportManifest, ImportOptions,
    SavedAudio, VoiceWavWriter,
};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

const PROCESS_POLICY: mon_native::process::Policy = mon_native::process::Purpose::Import.policy();

pub(crate) struct SelectedAudio {
    pub proof: Fingerprint,
    pub file_name: String,
    pub info: AudioInfo,
    file: File,
}

// Production callers obtain the helper from the signed bundled probe, not IPC.
pub(crate) fn inspect(
    input: &Path,
    helper: &Fingerprint,
    scratch: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<SelectedAudio, String> {
    let proof = Fingerprint::capture(input, cancelled)?;
    let watch = StableFile::watch(&proof)?;
    let file = File::open(&proof.path).map_err(|e| e.to_string())?;
    let file_name = input
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("音声ファイル名が不正です")?
        .to_owned();
    if file_name.chars().count() > 255 || file_name.chars().any(char::is_control) {
        return Err("音声ファイル名が長すぎるか制御文字を含んでいます".into());
    }
    let info = decode(helper, &proof.path, None, scratch, cancelled)?;
    mon_media::import::verify_input(&info, &file, proof.size, &proof.sha256, cancelled)?;
    watch.verify()?;
    proof.verify(cancelled)?;
    Ok(SelectedAudio {
        proof,
        file_name,
        info,
        file,
    })
}

pub(crate) fn decode(
    helper: &Fingerprint,
    input: &Path,
    output: Option<&Path>,
    scratch: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<AudioInfo, String> {
    mon_media::import::decode(input, output, cancelled, || {
        decode_with_helper(helper, input, output, scratch, cancelled)
    })
}

fn decode_with_helper(
    helper: &Fingerprint,
    input: &Path,
    output: Option<&Path>,
    scratch: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<AudioInfo, String> {
    helper.verify(cancelled)?;
    let watch = StableFile::watch(helper)?;
    let report = tempfile::Builder::new()
        .prefix(".mon-import-report-")
        .tempfile_in(scratch)
        .map_err(|e| e.to_string())?;
    // The Mac helper checks getppid() against MON's PID while decoding. A
    // guardian in between makes every native AAC/ALAC import look orphaned.
    // Keep its direct-parent protocol and reap this exact child on cancellation.
    #[cfg(target_os = "macos")]
    let mut launch = std::process::Command::new(&helper.path);
    #[cfg(target_os = "macos")]
    mon_native::process::configure(&mut launch, mon_native::process::Purpose::Import);
    #[cfg(not(target_os = "macos"))]
    let mut launch = OwnedCommand::for_purpose(&helper.path, mon_native::process::Purpose::Import)?;
    #[cfg(target_os = "macos")]
    let command = &mut launch;
    #[cfg(not(target_os = "macos"))]
    let command = &mut launch.command;
    command
        .arg("--import-audio")
        .arg(input)
        .arg(output.unwrap_or(Path::new("-")))
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(
            report.as_file().try_clone().map_err(|e| e.to_string())?,
        ))
        .stderr(Stdio::null());
    crate::local_engine::native_environment(command);
    #[cfg(target_os = "macos")]
    let mut child = ManagedChild::direct(launch.spawn().map_err(|e| e.to_string())?);
    #[cfg(not(target_os = "macos"))]
    let mut child = launch.spawn().map_err(|e| e.to_string())?;
    let started = Instant::now();
    let status = loop {
        check_cancelled(cancelled)?;
        watch.verify()?;
        if report
            .as_file()
            .metadata()
            .map_err(|e| e.to_string())?
            .len()
            > PROCESS_POLICY.stdout_bytes
        {
            return Err("音声検証の応答が大きすぎます".into());
        }
        if let Some(status) = child.child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if PROCESS_POLICY.expired(started.elapsed(), None) {
            return Err("音声の復号が時間上限を超えました".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    check_cancelled(cancelled)?;
    helper.verify(cancelled)?;
    let length = report
        .as_file()
        .metadata()
        .map_err(|e| e.to_string())?
        .len();
    if length == 0 || length > PROCESS_POLICY.stdout_bytes {
        return Err("音声検証の結果がありません".into());
    }
    let mut file = report.as_file().try_clone().map_err(|e| e.to_string())?;
    file.rewind().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(PROCESS_POLICY.stdout_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if !status.success() {
        let error: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        return Err(error
            .get("errorMessage")
            .and_then(|e| e.as_str())
            .unwrap_or("音声の復号に失敗しました")
            .chars()
            .take(2048)
            .collect());
    }
    let mut report: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let saved = report
        .as_object_mut()
        .ok_or("音声検証の応答が不正です")?
        .remove("savedAudio");
    let info: AudioInfo = serde_json::from_value(report).map_err(|e| e.to_string())?;
    info.validate()?;
    let expected = output.map(|_| SavedAudio::for_source(&info)).transpose()?;
    let saved: Option<SavedAudio> = saved
        .filter(|v| !v.is_null())
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?;
    if saved != expected {
        return Err("音声変換ヘルパーの保存形式が一致しません".into());
    }
    Ok(info)
}

#[cfg(test)]
pub(crate) fn import(
    storage: &Storage,
    selected: SelectedAudio,
    helper: &Fingerprint,
    title: &str,
    operation: &str,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(&str, u64),
) -> Result<ImportSnapshot, String> {
    import_configured(
        storage,
        selected,
        helper,
        title,
        operation,
        &ImportOptions::default(),
        cancelled,
        progress,
    )
}
pub(crate) fn import_configured(
    storage: &Storage,
    selected: SelectedAudio,
    helper: &Fingerprint,
    title: &str,
    operation: &str,
    options: &ImportOptions,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(&str, u64),
) -> Result<ImportSnapshot, String> {
    let SelectedAudio {
        proof,
        file_name,
        info,
        file,
    } = selected;
    crate::storage::imports::import_configured(
        storage,
        file,
        &file_name,
        &proof,
        &info,
        title,
        operation,
        options,
        cancelled,
        progress,
        |input, output, scratch| decode(helper, input, output, scratch, cancelled),
    )
}
