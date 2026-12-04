//! Local file import. Paths never become permanent analysis dependencies.
#[cfg(test)]
mod mp3;
use crate::audio::VerifiedAudio;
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
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, Write};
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
    mut selected: SelectedAudio,
    helper: &Fingerprint,
    title: &str,
    operation: &str,
    options: &ImportOptions,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(&str, u64),
) -> Result<ImportSnapshot, String> {
    selected.info.validate()?;
    check_cancelled(cancelled)?;
    if available_bytes(storage.import_scratch()?)?
        < selected.info.required_bytes(selected.proof.size)?
    {
        return Err(
            "保存先の空き容量が不足しています。原本と変換用音声の容量を確保してください".into(),
        );
    }
    let (snapshot, created) = storage.begin_audio_import_configured(
        title,
        operation,
        &selected.file_name,
        &selected.proof,
        &selected.info,
        options,
    )?;
    if snapshot.state == "ready" {
        return Ok(snapshot);
    }
    if !created || snapshot.state != "copying" {
        return Err("この取り込みは既に進行中または終了しています".into());
    }
    let _meeting_owner = storage.begin_meeting_work(&snapshot.meeting_id, "import", None)?;
    let base = match storage.audio_import_directory(&snapshot) {
        Ok(base) => base,
        Err(error) => {
            storage.fail_audio_import(&snapshot.id, "failed", &error)?;
            return Err(error);
        }
    };
    let original = base.join(format!("original.{}", selected.info.detected_format));
    let result = (|| -> Result<ImportSnapshot, String> {
        let watch = StableFile::watch(&selected.proof)?;
        selected.file.rewind().map_err(|e| e.to_string())?;
        let mut output = File::options()
            .write(true)
            .create_new(true)
            .open(&original)
            .map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 65536];
        let mut size = 0;
        loop {
            check_cancelled(cancelled)?;
            let count = selected.file.read(&mut buffer).map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            size += count as u64;
            if size > selected.proof.size {
                return Err("コピー中に元音声が変更されました".into());
            }
            output
                .write_all(&buffer[..count])
                .map_err(|e| e.to_string())?;
            hash.update(&buffer[..count]);
            progress("copying", size);
        }
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        watch.verify()?;
        if size != selected.proof.size
            || mon_core::hash::sha256_output_hex(hash.finalize()) != selected.proof.sha256
        {
            return Err("管理コピーのハッシュが元音声と一致しません".into());
        }
        storage.audio_import_converting(&snapshot.id)?;
        check_cancelled(cancelled)?;
        if available_bytes(&base)? < selected.info.required_bytes(0)? {
            return Err("変換用音声を保存する容量が不足しています".into());
        }
        let caf = base.join("recording.wav");
        progress("decoding", 0);
        let decoded = decode(helper, &original, Some(&caf), &base, cancelled)?;
        if decoded != selected.info {
            return Err("管理コピーの復号結果が確認した音声と一致しません".into());
        }
        let proof = Fingerprint::capture(&caf, cancelled)?;
        let mut audio = VerifiedAudio::open_cancellable(
            File::open(&caf).map_err(|e| e.to_string())?,
            proof.size,
            &proof.sha256,
            cancelled,
        )?;
        audio.require_wav()?;
        let saved_audio = SavedAudio::for_source(&decoded)?;
        if !saved_audio.matches(&audio.format) {
            return Err("解析用PCMの形式・長さが復号結果と一致しません".into());
        }
        drop(audio);
        // The verified decoded WAV is adopted directly; publication never rewrites PCM.
        progress("converting", decoded.frames);
        check_cancelled(cancelled)?;
        let manifest = ImportManifest {
            schema_version: 4,
            audio_format: Some("wav".into()),
            saved_audio: Some(saved_audio),
            meeting_id: snapshot.meeting_id.clone(),
            import_id: snapshot.id.clone(),
            original_file_name: selected.file_name.clone(),
            info: decoded.clone(),
            original: FileEvidence {
                size: selected.proof.size,
                sha256: selected.proof.sha256.clone(),
            },
            audio: FileEvidence {
                size: proof.size,
                sha256: proof.sha256,
            },
        };
        let mut pending = tempfile::Builder::new()
            .prefix(".mon-import-manifest-")
            .suffix(".part")
            .tempfile_in(&base)
            .map_err(|e| e.to_string())?;
        pending
            .write_all(&serde_json::to_vec(&manifest).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        pending.as_file().sync_all().map_err(|e| e.to_string())?;
        pending
            .persist_noclobber(base.join("manifest.json"))
            .map_err(|e| e.to_string())?;
        crate::native_fs::sync_directory(&base)?;
        progress("saving", decoded.frames);
        crate::audio_finalization::complete(&|| cancelled() || storage.data_write_blocked(), || {
            storage.finalize_audio_import_cancellable(&snapshot.id, cancelled)
        })
    })();
    match result {
        Ok(saved) => Ok(saved),
        Err(error) => {
            let cancellation = cancelled() && is_cancellation_error(&error);
            // A complete manifest is a recovery boundary, not disposable temp.
            if base.join("manifest.json").exists() && !cancellation {
                storage.audio_import_pending_finalization(&snapshot.id, &error)?;
                Err(format!(
                    "取り込み音声の保存を完了できませんでした。元音声は保持しています: {error}"
                ))
            } else {
                storage.fail_audio_import(
                    &snapshot.id,
                    if cancellation { "cancelled" } else { "failed" },
                    &error,
                )?;
                storage.cleanup_audio_import(&snapshot.id).map_err(|cause| {
                    format!("取り込みの一時ファイルを整理できませんでした。元ファイルは保持しています。{cause}")
                })?;
                Err(error)
            }
        }
    }
}
