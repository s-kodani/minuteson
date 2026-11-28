//! 旧録音マニフェストと CAF の検証。
use super::clock::{CaptureClock, CaptureEnd};
use super::*;

const MAX_CAPTURE_MANIFEST_BYTES: u64 = crate::capture_manifest::MAX_BYTES;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::storage::recordings) struct CaptureManifest {
    pub(in crate::storage::recordings) schema_version: u32,
    pub(in crate::storage::recordings) capture_mode: String,
    pub(in crate::storage::recordings) backend: String,
    #[serde(rename = "targetPIDs")]
    pub(in crate::storage::recordings) target_pids: Vec<i32>,
    #[serde(default, rename = "microphoneDeviceUID")]
    pub(in crate::storage::recordings) microphone_device_uid: Option<String>,
    #[serde(default)]
    pub(in crate::storage::recordings) target_application_identity:
        Option<crate::capture_scope::ApplicationIdentity>,
    pub(in crate::storage::recordings) state: String,
    pub(in crate::storage::recordings) errors: Vec<String>,
    pub(in crate::storage::recordings) microphone: CaptureTrack,
    pub(in crate::storage::recordings) system: CaptureTrack,
    #[serde(default)]
    pub(in crate::storage::recordings) system_audio_unreceived: bool,
    #[serde(default)]
    pub(in crate::storage::recordings) microphone_audio_unreceived: bool,
    #[serde(default)]
    pub(in crate::storage::recordings) capture_clock: Option<CaptureClock>,
    #[serde(default)]
    pub(in crate::storage::recordings) capture_end: Option<CaptureEnd>,
    #[serde(default)]
    pub(in crate::storage::recordings) recording_owner_id: Option<String>,
    #[serde(default)]
    pub(in crate::storage::recordings) clock_mapping_source: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::storage::recordings) struct CaptureTrack {
    pub(in crate::storage::recordings) frames: i64,
    pub(in crate::storage::recordings) sample_rate: Option<f64>,
    pub(in crate::storage::recordings) channels: Option<i64>,
    pub(in crate::storage::recordings) append_failures: i64,
    #[serde(default)]
    pub(in crate::storage::recordings) callback_count: i64,
    #[serde(default)]
    pub(in crate::storage::recordings) capture_failure: Option<String>,
    #[serde(default)]
    pub(in crate::storage::recordings) capture_failure_detail: Option<String>,
    #[serde(default)]
    pub(in crate::storage::recordings) clock_segments:
        Option<Vec<crate::audio_clock::ClockSegment>>,
    #[cfg(any(unix, windows))]
    #[serde(default)]
    pub(in crate::storage::recordings) raw_segments: Option<crate::recording_segments::Status>,
}

impl CaptureTrack {
    pub(in crate::storage::recordings) fn validated_format(
        &self,
    ) -> Result<(i64, i64, i64), String> {
        let rate = self.sample_rate.ok_or("録音のサンプルレートがありません")?;
        let channels = self.channels.ok_or("録音のチャンネル数がありません")?;
        if self.frames <= 0
            || self.append_failures != 0
            || !rate.is_finite()
            || !(8_000.0..=384_000.0).contains(&rate)
            || rate.fract() != 0.0
            || !(1..=8).contains(&channels)
        {
            return Err("録音トラックの形式または保存状態が不正です".into());
        }
        let rate = rate as i64;
        let duration = i128::from(self.frames) * 1_000_000 / i128::from(rate);
        // The recording requirement is not a four-hour stop policy. Keep the
        // timeline exactly representable across SQLite and JavaScript instead.
        if duration <= 0 || duration > 9_007_199_254_740_991 {
            return Err("録音時間が不正です".into());
        }
        Ok((rate, channels, duration as i64))
    }
}

impl Storage {
    pub(in crate::storage::recordings) fn read_capture_manifest(
        &self,
        proof: &CapturedFile,
    ) -> Result<CaptureManifest, String> {
        let mut bytes = Vec::new();
        File::open(self.managed_path(&proof.relative)?)
            .map_err(|error| error.to_string())?
            .take(MAX_CAPTURE_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_CAPTURE_MANIFEST_BYTES {
            return Err("録音manifestが大きすぎます".into());
        }
        crate::capture_manifest::validate_size(&bytes)?;
        if bytes.len() as i64 != proof.size_bytes
            || mon_core::hash::sha256_hex(&bytes) != proof.hash
        {
            return Err("録音manifestが検証中に変更されました".into());
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        // A test is not a meeting recording, even if both private CAF files
        // finalized successfully. Never adopt its short capture as a session.
        if value.get("captureTest").is_some() {
            return Err("録音前テストの音声を会議録音として確定することはできません".into());
        }
        // Preserve serde's duplicate-known-field rejection on the original
        // bytes; a Value alone would collapse conflicting fields.
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())
    }

    pub(in crate::storage::recordings) fn checked_capture_file(
        &self,
        relative: &Path,
        caf: Option<&CaptureTrack>,
    ) -> Result<CapturedFile, String> {
        let file = self.managed_path(relative)?;
        let root = self
            .root
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let actual = file.canonicalize().map_err(|error| error.to_string())?;
        if actual != root.join(relative) || !actual.is_file() {
            return Err("録音ファイルが管理領域外または通常ファイルではありません".into());
        }
        let handle = File::open(&actual).map_err(|error| error.to_string())?;
        let (size_bytes, hash) = if let Some(track) = caf {
            let (rate, channels, _) = track.validated_format()?;
            let (format, size, hash) = crate::audio::inspect_recorded_caf(
                handle.try_clone().map_err(|error| error.to_string())?,
                &|| false,
            )?;
            if format.frames != track.frames as u64
                || i64::from(format.sample_rate) != rate
                || i64::from(format.channels) != channels
            {
                return Err("録音CAFの実フレーム数・形式とmanifestが一致しません".into());
            }
            (
                i64::try_from(size).map_err(|_| "録音ファイルが大きすぎます")?,
                hash,
            )
        } else {
            let before = handle.metadata().map_err(|error| error.to_string())?;
            if before.len() > MAX_CAPTURE_MANIFEST_BYTES {
                return Err("録音manifestが大きすぎます".into());
            }
            let mut bytes = Vec::new();
            (&handle)
                .take(MAX_CAPTURE_MANIFEST_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            let after = handle.metadata().map_err(|error| error.to_string())?;
            if bytes.len() as u64 > MAX_CAPTURE_MANIFEST_BYTES {
                return Err("録音manifestが大きすぎます".into());
            }
            crate::capture_manifest::validate_size(&bytes)?;
            if bytes.len() as u64 != before.len()
                || after.len() != before.len()
                || after.modified().map_err(|error| error.to_string())?
                    != before.modified().map_err(|error| error.to_string())?
            {
                return Err("録音manifestが検証中に変更されました".into());
            }
            (bytes.len() as i64, mon_core::hash::sha256_hex(&bytes))
        };
        if size_bytes < if caf.is_some() { 16 } else { 2 } {
            return Err("録音ファイルが短すぎます".into());
        }
        // The producer flushes and closes each Windows CAF before publishing
        // state=saved. FlushFileBuffers on this read-only verification handle
        // would fail with ACCESS_DENIED; verification must not acquire a writer.
        #[cfg(unix)]
        handle.sync_all().map_err(|error| error.to_string())?;
        Ok(CapturedFile {
            relative: relative.to_owned(),
            size_bytes,
            hash,
        })
    }
}
