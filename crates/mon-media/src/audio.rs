use crate::native_fs::Metadata;
pub use crate::pcm::PcmFormat;
use crate::pcm::{decode_frames, read_caf_format, wav_format};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::time::SystemTime;

pub mod flac;
pub mod reuse;
pub use crate::wave;

pub const PREVIEW_FRAMES: u64 = 65_536;

pub struct VerifiedAudio {
    file: File,
    size: u64,
    modified: SystemTime,
    identity: String,
    pub format: PcmFormat,
    flac: Option<flac::FlacAudio>,
}

// Remember each verified WAV's hash and file stamp while the app runs. No descriptor,
// samples or durable state are retained. A new file identity, length or modification
// time requires a new full hash.
#[derive(Default)]
pub struct PlaybackWavCache(Mutex<HashSet<(String, String)>>);

impl PlaybackWavCache {
    pub fn open(
        &self,
        path: &Path,
        size: u64,
        hash: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<VerifiedAudio, String> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let before = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() != size {
            return Err("音声ファイルのサイズが保存時と一致しません".into());
        }
        let identity = reuse::stamp(&before);
        let proof = (hash.to_owned(), identity.clone());
        let hit = self.0.lock().is_ok_and(|proofs| proofs.contains(&proof));
        let audio = if hit {
            if cancelled() {
                return Err(mon_core::cancellation::AUDIO_FILE_CHECK.into());
            }
            let format = wav_format(&mut file, size)?;
            VerifiedAudio {
                file,
                size,
                identity,
                modified: before.modified().map_err(|e| e.to_string())?,
                format,
                flac: None,
            }
        } else {
            let mut audio = VerifiedAudio::open_cancellable(file, size, hash, cancelled)?;
            audio.require_wav()?;
            audio
        };
        let current = crate::native_fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !current.is_file() || reuse::stamp(&current) != audio.identity {
            return Err("再生準備中に音声ファイルが変更されました".into());
        }
        audio.check_unchanged()?;
        if !hit {
            if let Ok(mut proofs) = self.0.lock() {
                proofs.insert((proof.0, audio.identity.clone()));
            }
        }
        Ok(audio)
    }
}

impl VerifiedAudio {
    // Exercise header-only access for the legacy FLAC reader.
    #[cfg(any(test, feature = "test-support"))]
    pub fn open_saved_cancellable(
        mut file: File,
        expected_size: u64,
        expected_hash: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        if cancelled() {
            return Err(mon_core::cancellation::AUDIO_FILE_CHECK.into());
        }
        let before = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() != expected_size {
            return Err("音声ファイルのサイズが保存時と一致しません".into());
        }
        let mut magic = [0; 4];
        file.read_exact(&mut magic).map_err(|e| e.to_string())?;
        if &magic != b"fLaC" {
            return Self::open_cancellable(file, expected_size, expected_hash, cancelled);
        }
        let (format, flac) = flac::FlacAudio::open_saved(&mut file, expected_size, cancelled)?;
        let audio = Self {
            file,
            size: expected_size,
            identity: reuse::stamp(&before),
            modified: before.modified().map_err(|e| e.to_string())?,
            format,
            flac: Some(flac),
        };
        audio.check_unchanged()?;
        Ok(audio)
    }

    pub fn is_flac(&self) -> bool {
        self.flac.is_some()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn open(file: File, expected_size: u64, expected_hash: &str) -> Result<Self, String> {
        Self::open_cancellable(
            file,
            expected_size,
            expected_hash,
            &crate::test_support::never_cancelled,
        )
    }

    pub fn open_cancellable(
        mut file: File,
        expected_size: u64,
        expected_hash: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        if let Some(audio) = reuse::open(&file, expected_size, expected_hash, cancelled)? {
            return Ok(audio);
        }
        file.rewind().map_err(|e| e.to_string())?;
        let before = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() != expected_size {
            return Err("音声ファイルのサイズが保存時と一致しません".into());
        }
        let modified = before.modified().map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        let mut buffer = [0_u8; 65_536];
        loop {
            if cancelled() {
                return Err(mon_core::cancellation::AUDIO_FILE_CHECK.into());
            }
            let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        mon_native::file_verification::note_hashed(expected_size);
        if mon_core::hash::sha256_output_hex(hasher.finalize()) != expected_hash {
            return Err("音声ファイルのハッシュが保存時と一致しません".into());
        }
        file.rewind().map_err(|e| e.to_string())?;
        let mut magic = [0; 4];
        file.read_exact(&mut magic).map_err(|e| e.to_string())?;
        let (format, flac) = if &magic == b"fLaC" {
            let (format, audio) = flac::FlacAudio::open(&mut file, expected_size, cancelled)?;
            (format, Some(audio))
        } else if &magic == b"RIFF" || &magic == b"RF64" {
            (wav_format(&mut file, expected_size)?, None)
        } else {
            (read_caf_format(&mut file, expected_size)?, None)
        };
        let audio = Self {
            file,
            size: expected_size,
            modified,
            identity: reuse::stamp(&before),
            format,
            flac,
        };
        audio.check_unchanged()?;
        reuse::remember(&audio, expected_hash)?;
        Ok(audio)
    }

    /// Opens a FLAC that is being imported. Every frame is checked (CRC and PCM
    /// MD5); there is no saved hash to compare with.
    pub(crate) fn open_source_flac(
        mut file: File,
        size: u64,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        let before = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() != size {
            return Err("音声ファイルのサイズが保存時と一致しません".into());
        }
        let (format, flac) = flac::FlacAudio::open(&mut file, size, cancelled)?;
        let audio = Self {
            file,
            size,
            modified: before.modified().map_err(|e| e.to_string())?,
            identity: reuse::stamp(&before),
            format,
            flac: Some(flac),
        };
        audio.check_unchanged()?;
        Ok(audio)
    }

    pub fn require_caf(&mut self) -> Result<(), String> {
        self.file.rewind().map_err(|e| e.to_string())?;
        let mut magic = [0; 4];
        self.file
            .read_exact(&mut magic)
            .map_err(|e| e.to_string())?;
        if &magic != b"caff" {
            return Err("復号した音声がCAF形式ではありません".into());
        }
        self.check_unchanged()
    }

    pub fn require_wav(&mut self) -> Result<(), String> {
        self.file.rewind().map_err(|e| e.to_string())?;
        let layout = wave::inspect(&mut self.file, self.size)?;
        if layout.frames != self.format.frames {
            return Err("WAVの保存フレーム数が一致しません".into());
        }
        self.check_unchanged()
    }

    pub fn check_unchanged(&self) -> Result<(), String> {
        let metadata: Metadata =
            crate::native_fs::metadata(&self.file).map_err(|e| e.to_string())?;
        if reuse::stamp(&metadata) != self.identity
            || metadata.len() != self.size
            || metadata.modified().map_err(|e| e.to_string())? != self.modified
        {
            return Err("再生準備後に音声ファイルが変更されました".into());
        }
        Ok(())
    }

    pub fn identity_stamp(&self) -> Result<String, String> {
        self.check_unchanged()?;
        Ok(self.identity.clone())
    }

    pub fn read_frames(&mut self, offset: u64, frames: u64) -> Result<Vec<u8>, String> {
        if frames == 0
            || frames > PREVIEW_FRAMES
            || offset
                .checked_add(frames)
                .is_none_or(|end| end > self.format.frames)
        {
            return Err("音声の読出し範囲が不正です".into());
        }
        self.check_unchanged()?;
        if let Some(flac) = &mut self.flac {
            let output = flac.read_frames(offset, frames)?;
            self.check_unchanged()?;
            return Ok(output);
        }
        let format = &self.format;
        let position = format.pcm_data_offset() + offset * u64::from(format.bytes_per_frame());
        self.file
            .seek(SeekFrom::Start(position))
            .map_err(|e| e.to_string())?;
        let mut input = vec![0_u8; frames as usize * format.bytes_per_frame() as usize];
        self.file
            .read_exact(&mut input)
            .map_err(|e| e.to_string())?;
        self.check_unchanged()?;
        decode_frames(&input, format)
    }

    /// The raw recording-to-FLAC path must not use playback's sample clamp.
    /// Keep original finite Float32 values so the codec can reject overrange
    /// samples without publishing silently modified captured audio.
    pub fn read_raw_recording_frames(
        &mut self,
        offset: u64,
        frames: u64,
    ) -> Result<Vec<u8>, String> {
        if !self.format.is_raw_recording_segment()
            || self.flac.is_some()
            || frames == 0
            || frames > PREVIEW_FRAMES
            || offset
                .checked_add(frames)
                .is_none_or(|end| end > self.format.frames)
        {
            return Err("原音声PCMの読出し形式または範囲が不正です".into());
        }
        self.check_unchanged()?;
        let position =
            self.format.pcm_data_offset() + offset * u64::from(self.format.bytes_per_frame());
        self.file
            .seek(SeekFrom::Start(position))
            .map_err(|e| e.to_string())?;
        let mut input = vec![0_u8; frames as usize * self.format.bytes_per_frame() as usize];
        self.file
            .read_exact(&mut input)
            .map_err(|e| e.to_string())?;
        self.check_unchanged()?;
        if self.format.is_compact_recording_segment() {
            return Ok(input
                .chunks_exact(2)
                .flat_map(|b| {
                    (f32::from(i16::from_le_bytes(b.try_into().unwrap())) / 32768.0).to_le_bytes()
                })
                .collect());
        }
        for sample in input.chunks_exact(4) {
            if !f32::from_le_bytes(sample.try_into().unwrap()).is_finite() {
                return Err("原音声に非有限のPCM値が含まれています".into());
            }
        }
        Ok(input)
    }
}

pub fn inspect_recorded_caf(
    file: File,
    cancelled: &impl Fn() -> bool,
) -> Result<(PcmFormat, u64, String), String> {
    crate::pcm::inspect_recorded_pcm(
        file,
        cancelled,
        false,
        None,
        crate::operation_observation::file_check,
        crate::operation_observation::read,
    )
}

pub fn inspect_recorded_wav(
    file: File,
    cancelled: &impl Fn() -> bool,
) -> Result<(PcmFormat, u64, String), String> {
    crate::pcm::inspect_recorded_pcm(
        file,
        cancelled,
        true,
        None,
        crate::operation_observation::file_check,
        crate::operation_observation::read,
    )
}

pub fn inspect_recorded_wav_bound(
    file: File,
    cancelled: &impl Fn() -> bool,
    expected_pcm: &str,
) -> Result<(PcmFormat, u64, String), String> {
    crate::pcm::inspect_recorded_pcm(
        file,
        cancelled,
        true,
        Some(expected_pcm),
        crate::operation_observation::file_check,
        crate::operation_observation::read,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use crate::test_support::caf_fixture;

    fn open_fixture(bytes: &[u8]) -> Result<VerifiedAudio, String> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file.rewind().unwrap();
        VerifiedAudio::open(file, bytes.len() as u64, &mon_core::hash::sha256_hex(bytes))
    }

    #[test]
    fn recorded_caf_proof_binds_physical_format_samples_and_hash_without_rewriting() {
        for (channels, flags, bits, width, samples) in [
            (
                2,
                3,
                32,
                4,
                [0.25_f32.to_le_bytes(), (-0.5_f32).to_le_bytes()]
                    .concat()
                    .repeat(20000),
            ),
            (1, 1, 64, 8, f64::MAX.to_be_bytes().repeat(20000)),
            (1, 2, 24, 3, [0, 0, 0x80].repeat(30000)),
        ] {
            let bytes = caf_fixture(48000, channels, flags, bits, width, &samples);
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(&bytes).unwrap();
            let (format, size, hash) = inspect_recorded_caf(
                file.try_clone().unwrap(),
                &crate::test_support::never_cancelled,
            )
            .unwrap();
            assert_eq!(
                (format.sample_rate, format.channels, format.frames),
                (
                    48000,
                    channels,
                    samples.len() as u64 / u64::from(channels * width)
                )
            );
            assert_eq!(size, bytes.len() as u64);
            assert_eq!(hash, mon_core::hash::sha256_hex(&bytes));
            file.rewind().unwrap();
            let mut after = Vec::new();
            file.read_to_end(&mut after).unwrap();
            assert_eq!(after, bytes);
        }
    }

    #[test]
    fn recorded_caf_checks_nonfinite_samples_at_hash_block_boundaries_and_tail() {
        for (width, bits) in [(4_u32, 32), (8, 64)] {
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                for frame in [(65536 - 99) / width as usize, 39999] {
                    let mut samples = vec![0; 40000 * width as usize];
                    let bad = if width == 4 {
                        (value as f32).to_le_bytes().to_vec()
                    } else {
                        value.to_le_bytes().to_vec()
                    };
                    samples[frame * width as usize..(frame + 1) * width as usize]
                        .copy_from_slice(&bad);
                    let bytes = caf_fixture(48000, 1, 3, bits, width, &samples);
                    let mut file = tempfile::tempfile().unwrap();
                    file.write_all(&bytes).unwrap();
                    let error = inspect_recorded_caf(file, &crate::test_support::never_cancelled)
                        .err()
                        .unwrap();
                    assert!(error.contains("非有限"), "{error}");
                }
            }
        }
    }

    #[test]
    fn recorded_caf_inspection_rejects_cancel_mutation_and_unfinished_container() {
        let bytes = caf_fixture(48000, 1, 3, 32, 4, &vec![0; 200000]);
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        let checks = std::cell::Cell::new(0);
        let error = inspect_recorded_caf(file.try_clone().unwrap(), &|| {
            checks.set(checks.get() + 1);
            checks.get() == 3
        })
        .err()
        .unwrap();
        assert!(error.contains("中断"), "{error}");
        assert_eq!(
            crate::native_fs::metadata(&file).unwrap().len(),
            bytes.len() as u64
        );
        checks.set(0);
        let error = inspect_recorded_caf(file.try_clone().unwrap(), &|| {
            checks.set(checks.get() + 1);
            if checks.get() == 2 {
                file.set_len(bytes.len() as u64 - 1).unwrap();
            }
            false
        })
        .err()
        .unwrap();
        assert!(error.contains("検証中に変更"), "{error}");
        let mut incomplete = tempfile::tempfile().unwrap();
        incomplete.write_all(b"caff000000000000").unwrap();
        assert!(inspect_recorded_caf(incomplete, &crate::test_support::never_cancelled).is_err());
    }

    #[test]
    fn reads_only_requested_float_frames_in_channel_order() {
        let samples: Vec<u8> = [0.1_f32, 0.2, 0.3, 0.4, 0.5, 0.6]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let bytes = caf_fixture(48_000, 2, 3, 32, 4, &samples);
        let mut audio = open_fixture(&bytes).unwrap();
        let result = audio.read_frames(1, 1).unwrap();
        assert_eq!(result, samples[8..16]);
        assert_eq!(audio.format.frames, 3);
        assert!(audio.read_frames(3, 1).is_err());
        assert!(audio.read_frames(0, PREVIEW_FRAMES + 1).is_err());
    }

    #[test]
    fn big_endian_and_packed_or_padded_integers_have_correct_sign() {
        for (bits, width, little, samples) in [
            (16, 2, false, vec![0x80, 0, 0x40, 0]),
            (24, 3, true, vec![0, 0, 0x80, 0, 0, 0x40]),
            (24, 4, false, vec![0x80, 0, 0, 0, 0x40, 0, 0, 0]),
            (16, 4, true, vec![0, 0, 0, 0x80, 0, 0, 0, 0x40]),
        ] {
            let mut audio = open_fixture(&caf_fixture(
                16_000,
                1,
                if little { 2 } else { 0 },
                bits,
                width,
                &samples,
            ))
            .unwrap();
            let pcm = audio.read_frames(0, 2).unwrap();
            assert_eq!(f32::from_le_bytes(pcm[..4].try_into().unwrap()), -1.0);
            assert_eq!(f32::from_le_bytes(pcm[4..].try_into().unwrap()), 0.5);
        }
        let mut audio =
            open_fixture(&caf_fixture(16_000, 1, 1, 64, 8, &0.25_f64.to_be_bytes())).unwrap();
        assert_eq!(audio.read_frames(0, 1).unwrap(), 0.25_f32.to_le_bytes());
    }

    #[test]
    fn malformed_or_unfinalized_caf_and_nonfinite_samples_are_rejected() {
        let mut bytes = caf_fixture(48_000, 1, 3, 32, 4, &0.5_f32.to_le_bytes());
        assert!(open_fixture(&bytes[..bytes.len() - 1]).is_err());
        let data_header = 8 + 12 + 32 + 12 + 3;
        bytes[data_header + 4..data_header + 12].copy_from_slice(&(-1_i64).to_be_bytes());
        assert!(open_fixture(&bytes).is_err());
        let mut audio =
            open_fixture(&caf_fixture(48_000, 1, 3, 32, 4, &f32::NAN.to_le_bytes())).unwrap();
        assert!(audio.read_frames(0, 1).is_err());
        assert!(open_fixture(&caf_fixture(48_000, 0, 3, 32, 4, &[])).is_err());
    }

    #[test]
    fn changed_hash_and_size_are_rejected() {
        let bytes = caf_fixture(48_000, 1, 3, 32, 4, &0.5_f32.to_le_bytes());
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        file.rewind().unwrap();
        assert!(VerifiedAudio::open(
            file.try_clone().unwrap(),
            bytes.len() as u64,
            &"0".repeat(64)
        )
        .is_err());
        file.rewind().unwrap();
        let mut audio = VerifiedAudio::open(
            file.try_clone().unwrap(),
            bytes.len() as u64,
            &mon_core::hash::sha256_hex(&bytes),
        )
        .unwrap();
        file.set_len(bytes.len() as u64 - 1).unwrap();
        assert!(audio.read_frames(0, 1).is_err());
    }

    #[test]
    #[ignore = "requires AVFoundation fixtures generated by CafWriterSmoke.swift"]
    fn avfoundation_generated_caf_matches_all_channel_samples() {
        let directory =
            std::env::var("MON_PREVIEW_FIXTURE_DIR").expect("MON_PREVIEW_FIXTURE_DIR required");
        for name in ["source.caf", "result.caf"] {
            let path = std::path::Path::new(&directory).join(name);
            let bytes = std::fs::read(&path).unwrap();
            let mut audio = VerifiedAudio::open(
                File::open(path).unwrap(),
                bytes.len() as u64,
                &mon_core::hash::sha256_hex(&bytes),
            )
            .unwrap();
            assert_eq!(
                (
                    audio.format.frames,
                    audio.format.channels,
                    audio.format.sample_rate
                ),
                (4800, 2, 48000)
            );
            let result = audio.read_frames(0, 4800).unwrap();
            for frame in 0..4800 {
                for channel in 0..2 {
                    let index = (frame * 2 + channel) * 4;
                    let actual = f32::from_le_bytes(result[index..index + 4].try_into().unwrap());
                    let expected =
                        ((frame % 101) as f32 - 50.0) / 100.0 * (channel + 1) as f32 / 2.0;
                    assert!(
                        (actual - expected).abs() < 0.000001,
                        "{name}, frame {frame}, channel {channel}: {actual} != {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn change_time_only_update_keeps_the_audio_proof_valid() {
        let bytes = caf_fixture(48000, 1, 2, 24, 3, &[0, 0, 0x80].repeat(30000));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.caf");
        std::fs::write(&path, &bytes).unwrap();
        let audio = VerifiedAudio::open(
            File::open(&path).unwrap(),
            bytes.len() as u64,
            &mon_core::hash::sha256_hex(&bytes),
        )
        .unwrap();

        mon_native::change_time::advance(&path);
        audio.check_unchanged().unwrap();

        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut other = bytes.clone();
        other.push(0);
        std::fs::write(&path, other).unwrap();
        assert!(audio.check_unchanged().is_err());
    }

    #[test]
    fn playback_remembers_every_verified_wav_until_it_changes() {
        let root = tempfile::tempdir().unwrap();
        let cache = PlaybackWavCache::default();
        let recordings = [1_i16, 2].map(|sample| {
            let mut bytes = crate::wave::header(100).unwrap();
            bytes.extend(sample.to_le_bytes().repeat(100));
            let path = root.path().join(format!("{sample}.wav"));
            std::fs::write(&path, &bytes).unwrap();
            (path, bytes)
        });
        // 照合が取り消しを確かめた回数。中身を読み直すと1回より多くなる。
        let open = |index: usize| {
            let (path, bytes) = &recordings[index];
            let checks = std::cell::Cell::new(0);
            cache
                .open(
                    path,
                    bytes.len() as u64,
                    &mon_core::hash::sha256_hex(bytes),
                    &|| {
                        checks.set(checks.get() + 1);
                        false
                    },
                )
                .map(|_| checks.get())
        };
        assert!(open(0).unwrap() > 1);
        assert!(open(1).unwrap() > 1);
        for index in [0, 1, 0] {
            assert_eq!(open(index).unwrap(), 1);
        }
        // 同じ長さの別の中身に差し替えた録音は、次の再生の前に見つける。
        let (path, bytes) = &recordings[0];
        let mut replaced = bytes.clone();
        *replaced.last_mut().unwrap() ^= 1;
        mon_native::test_support::rewrite_with_distinct_modified(path, || {
            std::fs::write(path, &replaced).unwrap()
        });
        assert!(open(0).unwrap_err().contains("ハッシュ"));
        assert_eq!(open(1).unwrap(), 1);
    }
}
