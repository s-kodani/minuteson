//! Audio input validation and portable decoders.
mod mp3;
mod pcm;

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;

/// 取り込める音声の形式。
pub struct ImportFormat {
    pub extension: &'static str,
    pub codecs: &'static [&'static str],
    pub media_type: &'static str,
}

/// 選択画面・検査・保存・削除は、この表を使う。
pub const IMPORT_FORMATS: [ImportFormat; 4] = [
    ImportFormat {
        extension: "wav",
        codecs: &["pcm"],
        media_type: "audio/wav",
    },
    ImportFormat {
        extension: "mp3",
        codecs: &["mp3"],
        media_type: "audio/mpeg",
    },
    ImportFormat {
        extension: "m4a",
        codecs: &["aac", "alac"],
        media_type: "audio/mp4",
    },
    ImportFormat {
        extension: "flac",
        codecs: &["flac"],
        media_type: "audio/flac",
    },
];

/// 選択画面で選べる拡張子。
pub const IMPORT_EXTENSIONS: [&str; IMPORT_FORMATS.len()] = {
    let mut extensions = [""; IMPORT_FORMATS.len()];
    let mut index = 0;
    while index < extensions.len() {
        extensions[index] = IMPORT_FORMATS[index].extension;
        index += 1;
    }
    extensions
};

pub fn import_format(extension: &str) -> Option<&'static ImportFormat> {
    IMPORT_FORMATS
        .iter()
        .find(|format| format.extension == extension)
}

/// 取り込みの作業領域にある管理コピーの名前（`original.<拡張子>`）か。
pub fn is_import_original(name: &str) -> bool {
    name.strip_prefix("original.")
        .is_some_and(|extension| import_format(extension).is_some())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_speakers: Option<u32>,
}
impl ImportOptions {
    /// 保存済みの取り込み条件を読むときの検査（以前の上限100人を保つ）。
    pub fn validate(&self) -> Result<(), String> {
        mon_core::job::validate_speaker_count(self.num_speakers)
    }
    /// 新しく受け取る取り込み条件の検査（上限50人）。
    pub fn validate_requested(&self) -> Result<(), String> {
        mon_core::job::validate_requested_speaker_count(self.num_speakers)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AudioInfo {
    pub schema_version: u32,
    pub detected_format: String,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u64,
    pub duration_us: i64,
}
impl AudioInfo {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || !import_format(&self.detected_format)
                .is_some_and(|format| format.codecs.contains(&self.codec.as_str()))
            || !(8000..=384000).contains(&self.sample_rate)
            || !(1..=8).contains(&self.channels)
            || self.frames == 0
            || self.frames > u64::from(self.sample_rate) * 14400
            || self.duration_us != (self.frames * 1_000_000 / u64::from(self.sample_rate)) as i64
        {
            return Err("音声の形式・長さが対応範囲外です".into());
        }
        Ok(())
    }
    pub fn required_bytes(&self, original: u64) -> Result<u64, String> {
        self.validate()?;
        let wav = self
            .frames
            .checked_mul(16000)
            .map(|n| n.div_ceil(u64::from(self.sample_rate)))
            .and_then(|n| n.checked_mul(2))
            .ok_or("音声保存に必要な容量が範囲外です")?;
        wav.checked_add(80)
            .and_then(|n| n.checked_add(original))
            .and_then(|n| n.checked_add(128 * 1024 * 1024))
            .ok_or("音声保存に必要な容量が範囲外です".into())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SavedAudio {
    pub policy: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u64,
}
impl SavedAudio {
    pub fn for_source(source: &AudioInfo) -> Result<Self, String> {
        source.validate()?;
        Ok(Self {
            policy: mon_core::media::voice::POLICY.into(),
            sample_rate: 16000,
            channels: 1,
            frames: mon_core::media::voice::frames(source.frames, source.sample_rate)
                .ok_or("変換後のフレーム数が範囲外です")?,
        })
    }
    pub fn matches(&self, format: &crate::audio::PcmFormat) -> bool {
        format.is_canonical_wav()
            && format.frames == self.frames
            && format.sample_rate == self.sample_rate
            && format.channels == self.channels
    }
}

/// Streams directly into the canonical WAV; no full-rate decoded copy is created.
pub struct VoiceWavWriter {
    file: std::io::BufWriter<File>,
    converter: mon_core::media::voice::VoiceConverter,
    rate: u32,
    channels: usize,
    source_frames: u64,
    saved_frames: u64,
}
impl VoiceWavWriter {
    pub fn new(path: &Path, rate: u32, channels: u32) -> Result<Self, String> {
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        crate::windows_files::set_private(path)?;
        Self::from_file(file, rate, channels)
    }
    pub fn from_file(file: File, rate: u32, channels: u32) -> Result<Self, String> {
        let mut file = std::io::BufWriter::new(file);
        file.write_all(&crate::audio::wave::streaming_header(0)?)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            file,
            converter: mon_core::media::voice::VoiceConverter::new(rate, channels)
                .map_err(str::to_owned)?,
            rate,
            channels: channels as usize,
            source_frames: 0,
            saved_frames: 0,
        })
    }
    pub fn push(&mut self, pcm: &[f32]) -> Result<(), String> {
        let start = self.source_frames * 1_000_000_000 / u64::from(self.rate);
        self.source_frames += (pcm.len() / self.channels) as u64;
        let end = self.source_frames * 1_000_000_000 / u64::from(self.rate);
        let file = &mut self.file;
        let saved = &mut self.saved_frames;
        let mut io_error = None;
        let result = self
            .converter
            .push(pcm, start as i64, end as i64, &mut |pcm, _, _| {
                let bytes: Vec<_> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
                if let Err(e) = file.write_all(&bytes) {
                    io_error = Some(e.to_string());
                    return Err("WAV write failed");
                }
                *saved += pcm.len() as u64;
                Ok(())
            });
        result.map_err(|e| io_error.unwrap_or_else(|| e.into()))
    }
    pub fn finish(mut self) -> Result<(), String> {
        let file = &mut self.file;
        let saved = &mut self.saved_frames;
        let mut io_error = None;
        let result = self.converter.finish(&mut |pcm, _, _| {
            let bytes: Vec<_> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
            if let Err(e) = file.write_all(&bytes) {
                io_error = Some(e.to_string());
                return Err("WAV write failed");
            }
            *saved += pcm.len() as u64;
            Ok(())
        });
        result.map_err(|e| io_error.unwrap_or_else(|| e.into()))?;
        if Some(self.saved_frames) != mon_core::media::voice::frames(self.source_frames, self.rate)
        {
            return Err("変換後のフレーム数が一致しません".into());
        }
        self.file.rewind().map_err(|e| e.to_string())?;
        self.file
            .write_all(&crate::audio::wave::streaming_header(self.saved_frames)?)
            .map_err(|e| e.to_string())?;
        self.file.flush().map_err(|e| e.to_string())?;
        self.file.get_ref().sync_all().map_err(|e| e.to_string())
    }
}

/// Dispatches portable formats without starting the platform import helper.
pub fn decode(
    input: &Path,
    output: Option<&Path>,
    cancelled: &impl Fn() -> bool,
    platform_decoder: impl FnOnce() -> Result<AudioInfo, String>,
) -> Result<AudioInfo, String> {
    let mut header = [0; 3];
    File::open(input)
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|e| e.to_string())?;
    if &header == b"ID3" || (header[0] == 0xff && header[1] & 0xe0 == 0xe0) {
        return mp3::decode(input, output, cancelled);
    }
    if &header == b"RIF" || &header == b"fLa" {
        return pcm::decode(input, output, cancelled);
    }
    platform_decoder()
}

const IMPORT_CANCELLED: &str = "音声取り込みを中断しました";

/// These errors originate at explicit cancellation checkpoints. The cancel
/// flag alone cannot distinguish them from a concurrent I/O or cleanup error.
pub fn is_cancellation_error(error: &str) -> bool {
    matches!(
        error,
        IMPORT_CANCELLED
            | "解析停止の待機を取り消しました"
            | "ファイル照合を中断しました"
            | "音声ファイルの照合を中断しました"
            | "録音音声の照合を中断しました"
            | "FLAC音声処理を中断しました"
            | "取り込み保存の検証を停止しました"
            | "取り込み形式の移行を停止しました"
            | "取り込み回復の検証を停止しました"
    )
}

pub fn check_cancelled(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err(IMPORT_CANCELLED.into())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
// libc の statvfs の型の幅は OS で違う（macOS の f_frsize は u64、Linux などでは別の幅）。
// OS をまたいで同じ式にするため、同じ型への変換を許す。
#[allow(clippy::unnecessary_cast)]
pub fn available_bytes(root: &Path) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(root.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // Valid NUL-terminated path and an output struct owned by this call.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let stats = unsafe { stats.assume_init() };
    (stats.f_bavail as u64)
        .checked_mul(stats.f_frsize as u64)
        .ok_or("保存先容量が範囲外です".into())
}
#[cfg(windows)]
pub fn available_bytes(root: &Path) -> Result<u64, String> {
    crate::windows_files::available(root)
}
#[cfg(not(any(unix, windows)))]
pub fn available_bytes(_: &Path) -> Result<u64, String> {
    Err("このOSの音声取り込みはまだ接続されていません".into())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportManifest {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_format: Option<String>,
    pub meeting_id: String,
    pub import_id: String,
    pub original_file_name: String,
    pub info: AudioInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_audio: Option<SavedAudio>,
    pub original: FileEvidence,
    pub audio: FileEvidence,
}
impl ImportManifest {
    pub fn validate_format(&self) -> Result<(), String> {
        if self.schema_version == 4
            && self.audio_format.as_deref() == Some("wav")
            && self.saved_audio.as_ref() == Some(&SavedAudio::for_source(&self.info)?)
        {
            Ok(())
        } else {
            Err("取り込みmanifestの音声形式・形式版が不正です".into())
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct FileEvidence {
    pub size: u64,
    pub sha256: String,
}

#[cfg(test)]
mod format_tests {
    use super::*;

    fn info(format: &str, codec: &str) -> AudioInfo {
        AudioInfo {
            schema_version: 1,
            detected_format: format.into(),
            codec: codec.into(),
            sample_rate: 16000,
            channels: 1,
            frames: 16000,
            duration_us: 1_000_000,
        }
    }

    #[test]
    fn every_listed_format_is_accepted_and_no_other() {
        let mut listed = Vec::new();
        for format in &IMPORT_FORMATS {
            for codec in format.codecs {
                info(format.extension, codec).validate().unwrap();
            }
            assert!(is_import_original(&format!(
                "original.{}",
                format.extension
            )));
            listed.push((format.extension, format.media_type));
        }
        assert_eq!(
            listed,
            [
                ("wav", "audio/wav"),
                ("mp3", "audio/mpeg"),
                ("m4a", "audio/mp4"),
                ("flac", "audio/flac"),
            ]
        );
        assert_eq!(IMPORT_EXTENSIONS, ["wav", "mp3", "m4a", "flac"]);
        assert!(info("ogg", "vorbis").validate().is_err());
        assert!(info("wav", "mp3").validate().is_err());
        for name in [
            "original.ogg",
            "original",
            "original.wav.bak",
            "recording.wav",
        ] {
            assert!(!is_import_original(name), "{name}");
        }
    }
}
