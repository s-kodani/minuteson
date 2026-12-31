#[cfg(test)]
mod tests {
    use super::super::AudioInfo;
    use mon_media::test_support::{apev2_tag, id3v1_tag, mp3_frames};
    use std::{fs::File, path::Path};

    fn decode(
        path: &Path,
        output: Option<&Path>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<AudioInfo, String> {
        mon_media::import::decode(path, output, cancelled, || {
            unreachable!("synthetic MP3 test must use the portable decoder")
        })
    }

    #[test]
    fn mp3_trailing_tags_preserve_inspection_pcm_and_source() {
        use crate::audio_import::{import, inspect};
        use crate::local_engine::Fingerprint;
        use crate::storage::Storage;

        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("meetings")).unwrap();
        let frames = mp3_frames();
        let plain = root.path().join("plain.mp3");
        let cancelled = &crate::test_support::never_cancelled;
        std::fs::write(&plain, &frames).unwrap();
        // MP3は共通デコーダーを使うため、この検証用のファイルは起動されない。
        let helper = Fingerprint::capture(&plain, cancelled).unwrap();
        let inspect_and_import = |input: &Path, name| -> Result<(AudioInfo, Vec<u8>), String> {
            let selected = inspect(input, &helper, root.path(), cancelled)?;
            let info = selected.info.clone();
            let imported = import(
                &storage,
                selected,
                &helper,
                name,
                &uuid::Uuid::new_v4().to_string(),
                cancelled,
                &|_, _| {},
            )
            .map_err(|error| format!("{error:?}"))?;
            assert_eq!(imported.state, "ready");
            let wav = storage
                .audio_import_directory(&imported)?
                .join("recording.wav");
            Ok((info, std::fs::read(wav).unwrap()))
        };
        let (expected, expected_wav) = inspect_and_import(&plain, "plain").unwrap();
        assert_eq!(expected.frames, 3 * 1152);

        let id3v1 = id3v1_tag();
        let mut id3_with_magic = id3v1;
        id3_with_magic[96..104].copy_from_slice(b"APETAGEX");
        let mut value_with_magic = [b'a'; 96];
        value_with_magic[..3].copy_from_slice(b"TAG");
        for (name, tags) in [
            ("id3v1", id3v1.to_vec()),
            ("id3v1-with-ape-magic", id3_with_magic.to_vec()),
            ("apev2", apev2_tag(false, b"test")),
            (
                "apev2-id3v1",
                [apev2_tag(false, b"test"), id3v1.to_vec()].concat(),
            ),
            ("apev2-header", apev2_tag(true, b"test")),
            (
                "apev2-header-id3v1",
                [apev2_tag(true, b"test"), id3v1.to_vec()].concat(),
            ),
            ("apev2-with-id3-magic", apev2_tag(false, &value_with_magic)),
        ] {
            let bytes = [frames.as_slice(), &tags].concat();
            let input = root.path().join(format!("{name}.mp3"));
            std::fs::write(&input, &bytes).unwrap();
            let (info, wav) =
                inspect_and_import(&input, name).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(info, expected, "{name}");
            assert_eq!(wav, expected_wav, "{name}");
            assert_eq!(std::fs::read(input).unwrap(), bytes, "{name}");
        }
        assert_eq!(std::fs::read(plain).unwrap(), frames);
    }

    #[test]
    #[ignore = "requires MON_IMPORT_FFMPEG; independent MPEG1/2/2.5 and gapless PCM comparison"]
    fn ffmpeg_mp3_variants_preserve_gapless_count_pcm_and_reject_truncation() {
        use crate::audio::VerifiedAudio;
        use crate::local_engine::Fingerprint;
        use std::process::Command;
        let ffmpeg = std::env::var("MON_IMPORT_FFMPEG").unwrap();
        let root = tempfile::tempdir().unwrap();
        for (rate, channels, vbr) in [(44100_u32, 2, true), (16000, 2, false), (8000, 1, true)] {
            let mp3 = root.path().join(format!("{rate}.unrelated"));
            let result = Command::new(&ffmpeg)
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=300:duration=2",
                ])
                .args([
                    "-ar",
                    &rate.to_string(),
                    "-ac",
                    &channels.to_string(),
                    "-c:a",
                    "libmp3lame",
                ])
                .args(if vbr { ["-q:a", "4"] } else { ["-b:a", "64k"] })
                .args(["-f", "mp3"])
                .arg(&mp3)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let inspected = decode(&mp3, None, &crate::test_support::never_cancelled).unwrap();
            assert_eq!(inspected.frames, u64::from(rate) * 2);
            assert_eq!(inspected.channels, channels);
            let wav = root.path().join(format!("{rate}.wav"));
            assert_eq!(
                decode(&mp3, Some(&wav), &crate::test_support::never_cancelled).unwrap(),
                inspected
            );
            assert!(decode(&mp3, Some(&wav), &crate::test_support::never_cancelled).is_err());
            let raw = root.path().join(format!("{rate}.raw"));
            let result = Command::new(&ffmpeg)
                .args(["-nostdin", "-v", "error", "-i"])
                .arg(&mp3)
                .args(["-f", "f32le"])
                .arg(&raw)
                .output()
                .unwrap();
            assert!(result.status.success());
            let expected = std::fs::read(raw).unwrap();
            assert_eq!(
                expected.len() as u64,
                inspected.frames * u64::from(channels) * 4
            );
            let proof = Fingerprint::capture(&wav, &crate::test_support::never_cancelled).unwrap();
            let mut audio =
                VerifiedAudio::open(File::open(&wav).unwrap(), proof.size, &proof.sha256).unwrap();
            audio.require_wav().unwrap();
            let mut converter =
                mon_core::media::voice::VoiceConverter::new(rate, channels).unwrap();
            let mut compact = Vec::new();
            let mut sink = |pcm: &[i16], _, _| {
                compact.extend_from_slice(pcm);
                Ok(())
            };
            let mut first = 0;
            for bytes in expected.chunks(4096 * channels as usize * 4) {
                let samples: Vec<f32> = bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                    .collect();
                let last = first + samples.len() as u64 / u64::from(channels);
                converter
                    .push(
                        &samples,
                        (first * 1000000000 / u64::from(rate)) as i64,
                        (last * 1000000000 / u64::from(rate)) as i64,
                        &mut sink,
                    )
                    .unwrap();
                first = last;
            }
            converter.finish(&mut sink).unwrap();
            assert_eq!(audio.format.frames as usize, compact.len());
            assert_eq!(
                (audio.format.sample_rate, audio.format.channels),
                (16000, 1)
            );
            assert_eq!(proof.size, 80 + audio.format.frames * 2);
            let mut offset = 0;
            while offset < audio.format.frames {
                let n = (audio.format.frames - offset).min(4096);
                let samples = audio.read_frames(offset, n).unwrap();
                for (i, sample) in samples.chunks_exact(4).enumerate() {
                    let actual = f32::from_le_bytes(sample.try_into().unwrap());
                    let expected = f32::from(compact[offset as usize + i]) / 32768.0;
                    assert!(
                        (actual - expected).abs() < 0.001,
                        "{rate}: {actual} != {expected}"
                    );
                }
                offset += n;
            }
            let bytes = std::fs::read(&mp3).unwrap();
            std::fs::write(&mp3, &bytes[..bytes.len() - 1]).unwrap();
            assert!(decode(&mp3, None, &crate::test_support::never_cancelled).is_err());
        }
    }
}
