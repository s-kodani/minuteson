//! 旧録音マニフェストと CAF の検証。
use super::clock::{CaptureClock, CaptureEnd};
use super::*;

const MAX_CAPTURE_MANIFEST_BYTES: u64 = crate::capture_manifest::MAX_BYTES;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CaptureManifest {
    pub(super) schema_version: u32,
    pub(super) capture_mode: String,
    pub(super) backend: String,
    #[serde(rename = "targetPIDs")]
    pub(super) target_pids: Vec<i32>,
    #[serde(default, rename = "microphoneDeviceUID")]
    pub(super) microphone_device_uid: Option<String>,
    #[serde(default)]
    pub(super) target_application_identity: Option<crate::capture_scope::ApplicationIdentity>,
    pub(super) state: String,
    pub(super) errors: Vec<String>,
    pub(super) microphone: CaptureTrack,
    pub(super) system: CaptureTrack,
    #[serde(default)]
    pub(super) system_audio_unreceived: bool,
    #[serde(default)]
    pub(super) microphone_audio_unreceived: bool,
    #[serde(default)]
    pub(super) capture_clock: Option<CaptureClock>,
    #[serde(default)]
    pub(super) capture_end: Option<CaptureEnd>,
    #[serde(default)]
    pub(super) recording_owner_id: Option<String>,
    #[serde(default)]
    pub(super) clock_mapping_source: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CaptureTrack {
    pub(super) frames: i64,
    pub(super) sample_rate: Option<f64>,
    pub(super) channels: Option<i64>,
    pub(super) append_failures: i64,
    #[serde(default)]
    pub(super) callback_count: i64,
    #[serde(default)]
    pub(super) capture_failure: Option<String>,
    #[serde(default)]
    pub(super) capture_failure_detail: Option<String>,
    #[serde(default)]
    pub(super) clock_segments: Option<Vec<crate::audio_clock::ClockSegment>>,
    #[cfg(any(unix, windows))]
    #[serde(default)]
    pub(super) raw_segments: Option<crate::recording_segments::Status>,
}

impl CaptureTrack {
    pub(super) fn validated_format(&self) -> Result<(i64, i64, i64), String> {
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
    pub(super) fn read_capture_manifest(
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

    pub(super) fn checked_capture_file(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::recordings::tests::saved_probe_fixture;

    #[test]
    fn recording_duration_has_no_four_hour_cap_but_requires_an_exact_safe_timeline() {
        let mut track = CaptureTrack {
            frames: 8_000 * 14_460,
            sample_rate: Some(8_000.0),
            channels: Some(1),
            append_failures: 0,
            callback_count: 0,
            capture_failure: None,
            capture_failure_detail: None,
            clock_segments: None,
            #[cfg(any(unix, windows))]
            raw_segments: None,
        };
        assert_eq!(track.validated_format().unwrap(), (8000, 1, 14_460_000_000));
        track.frames = 8_000 * 86_400;
        assert_eq!(track.validated_format().unwrap().2, 86_400_000_000);
        // Largest complete frame count that fits the exact JS microsecond range.
        track.frames = (9_007_199_254_740_991_i128 * 8000 / 1_000_000) as i64;
        assert!(track.validated_format().is_ok());
        track.frames += 1;
        assert!(track.validated_format().is_err());
        for frames in [0, -1, i64::MAX] {
            track.frames = frames;
            assert!(track.validated_format().is_err());
        }
        track.frames = 8000;
        for rate in [
            None,
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(7999.0),
            Some(8000.5),
            Some(384001.0),
        ] {
            track.sample_rate = rate;
            assert!(track.validated_format().is_err());
        }
        track.sample_rate = Some(8000.0);
        for channels in [None, Some(0), Some(9)] {
            track.channels = channels;
            assert!(track.validated_format().is_err());
        }
        track.channels = Some(1);
        track.append_failures = 1;
        assert!(track.validated_format().is_err());
    }

    #[test]
    fn parsed_capture_manifest_must_match_the_exact_registered_hash() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().into()).unwrap();
        let (_, _, output, mut manifest) = saved_probe_fixture(&storage);
        let path = output.join("manifest.json");
        let relative = path.strip_prefix(&storage.root).unwrap();
        let proof = storage.checked_capture_file(relative, None).unwrap();
        assert_eq!(
            storage.read_capture_manifest(&proof).unwrap().state,
            "saved"
        );
        manifest["state"] = serde_json::json!("ready");
        let changed = serde_json::to_vec(&manifest).unwrap();
        assert_eq!(changed.len() as i64, proof.size_bytes);
        std::fs::write(&path, &changed).unwrap();
        let error = storage.read_capture_manifest(&proof).err().unwrap();
        assert!(error.contains("検証中に変更"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), changed);
    }

    #[test]
    fn oversized_capture_manifest_is_rejected_before_hashing_and_after_a_prior_proof() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().into()).unwrap();
        let (_, _, output, _) = saved_probe_fixture(&storage);
        let path = output.join("manifest.json");
        let relative = path.strip_prefix(&storage.root).unwrap();
        let proof = storage.checked_capture_file(relative, None).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(1024 * 1024 * 1024).unwrap();
        let error = storage.checked_capture_file(relative, None).err().unwrap();
        assert!(error.contains("大きすぎ"), "{error}");
        let error = storage.read_capture_manifest(&proof).err().unwrap();
        assert!(error.contains("大きすぎ"), "{error}");
        assert_eq!(file.metadata().unwrap().len(), 1024 * 1024 * 1024);
    }
}
