use super::*;
use mon_native::file_verification::Fingerprint;

fn fixture(bits: u16, valid_bits: Option<u16>, codec: u16, samples: &[u8]) -> Vec<u8> {
    let extended = valid_bits.is_some();
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&(if extended { 0xfffeu16 } else { codec }).to_le_bytes());
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&48000u32.to_le_bytes());
    fmt.extend_from_slice(&(48000u32 * u32::from(bits / 8)).to_le_bytes());
    fmt.extend_from_slice(&(bits / 8).to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    if let Some(valid) = valid_bits {
        fmt.extend_from_slice(&22u16.to_le_bytes());
        fmt.extend_from_slice(&valid.to_le_bytes());
        fmt.extend_from_slice(&0u32.to_le_bytes());
        fmt.extend_from_slice(&codec.to_le_bytes());
        fmt.extend_from_slice(&[0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
    }
    let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    wav.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    wav.extend_from_slice(&fmt);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(samples);
    if !samples.len().is_multiple_of(2) {
        wav.push(0);
    }
    let length = (wav.len() - 8) as u32;
    wav[4..8].copy_from_slice(&length.to_le_bytes());
    wav
}

fn read(bytes: &[u8]) -> Result<(Wave, Vec<f32>), String> {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(bytes).unwrap();
    file.rewind().unwrap();
    let format = wave(&mut file)?;
    file.seek(SeekFrom::Start(format.offset)).unwrap();
    let mut samples = vec![0; format.frames as usize * usize::from(format.bits / 8)];
    file.read_exact(&mut samples).unwrap();
    let pcm = samples
        .chunks_exact(usize::from(format.bits / 8))
        .map(|s| format.sample(s))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((format, pcm))
}

#[test]
fn extensible_integer_uses_left_aligned_valid_bits() {
    // Deliberately nonzero padding must not become part of the sample.
    let samples = [i32::MIN | 0xff, -1073741824 | 0xff, 0xff, 1073741824 | 0xff];
    let raw: Vec<_> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let (format, pcm) = read(&fixture(32, Some(24), 1, &raw)).unwrap();
    assert_eq!(format.valid_bits, 24);
    assert_eq!(format.frames, 4);
    assert_eq!(format.rate, 48000);
    assert_eq!(format.channels, 1);
    assert_eq!(pcm, [-1.0, -0.5, 0.0, 0.5]);
    for (bits, valid, raw) in [
        (24, 20, vec![15, 0, 128, 15, 0, 192, 15, 0, 0, 15, 0, 64]),
        (16, 12, vec![15, 128, 15, 192, 15, 0, 15, 64]),
        (8, 4, vec![15, 79, 143, 207]),
        (8, 1, vec![127, 127, 255, 255]),
    ] {
        let (_, pcm) = read(&fixture(bits, Some(valid), 1, &raw)).unwrap();
        let expected = if valid == 1 {
            [-1.0, -1.0, 0.0, 0.0]
        } else {
            [-1.0, -0.5, 0.0, 0.5]
        };
        assert_eq!(pcm, expected, "{valid} in {bits}");
    }
}

#[test]
fn ordinary_integer_and_float_wav_keep_their_scaling() {
    for (bits, codec, raw) in [
        (8, 1, vec![0, 64, 128, 192]),
        (16, 1, vec![0, 128, 0, 192, 0, 0, 0, 64]),
        (24, 1, vec![0, 0, 128, 0, 0, 192, 0, 0, 0, 0, 0, 64]),
        (
            32,
            1,
            [-2147483648i32, -1073741824, 0, 1073741824]
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect(),
        ),
        (
            32,
            3,
            [-1.0f32, -0.5, 0.0, 0.5]
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect(),
        ),
        (
            64,
            3,
            [-1.0f64, -0.5, 0.0, 0.5]
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect(),
        ),
    ] {
        for extension in [None, Some(bits)] {
            assert_eq!(
                read(&fixture(bits, extension, codec, &raw)).unwrap().1,
                [-1.0, -0.5, 0.0, 0.5]
            );
        }
    }
}

#[test]
fn malformed_valid_bits_and_float_nonfinite_values_are_rejected() {
    for (bits, valid, codec) in [(32, 0, 1), (16, 17, 1), (32, 24, 3), (64, 0, 3)] {
        assert!(read(&fixture(
            bits,
            Some(valid),
            codec,
            &vec![0; usize::from(bits / 8)]
        ))
        .is_err());
    }
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(read(&fixture(32, Some(32), 3, &value.to_le_bytes())).is_err());
    }
    let mut truncated_extension = fixture(32, Some(24), 1, &[0; 4]);
    truncated_extension[36..38].copy_from_slice(&23u16.to_le_bytes());
    assert!(read(&truncated_extension).is_err());
}

#[test]
fn shared_decoder_publishes_valid24_in32_as_canonical_wav() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().canonicalize().unwrap();
    let input = directory.join("valid24-in32.wav");
    let output = directory.join("recording.wav");
    let raw: Vec<_> = [i32::MIN, -1073741824, 0, 1073741824]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let original = fixture(32, Some(24), 1, &raw);
    std::fs::write(&input, &original).unwrap();
    let info = decode(&input, Some(&output), &|| false).unwrap();
    assert_eq!(info.frames, 4);
    assert_eq!(info.sample_rate, 48000);
    let wav = std::fs::read(&output).unwrap();
    assert_eq!(wav.len(), 80 + 2 * 2);
    assert_eq!(&wav[..4], b"RIFF");
    let proof = Fingerprint::capture(&output, &|| false).unwrap();
    let mut audio = VerifiedAudio::open_cancellable(
        File::open(&output).unwrap(),
        proof.size,
        &proof.sha256,
        &|| false,
    )
    .unwrap();
    audio.require_wav().unwrap();
    assert_eq!(audio.format.sample_rate, 16000);
    assert_eq!(audio.format.channels, 1);
    assert_eq!(audio.format.frames, 2);
    assert_eq!(std::fs::read(&input).unwrap(), original);
    assert!(decode(&input, Some(&output), &|| false).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), wav);
}

fn flac_source(root: &Path, frames: usize) -> Vec<u8> {
    let (mut input, _) = crate::test_support::caf_audio_fixture(root, 16000, 1, frames);
    let path = root.join("fixture.flac");
    crate::audio::flac::write_segment(&mut input, 0, frames as u64, &path, &|| false, &|_| {})
        .unwrap();
    std::fs::read(path).unwrap()
}

// 文言を書き写さず、復号を実際に止めた結果が、取り込みの取り消しと判定されることを確かめる。
#[test]
fn a_decode_stopped_at_any_checkpoint_is_recognized_as_a_cancellation() {
    use std::cell::Cell;
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().canonicalize().unwrap();
    let input = directory.join("input");
    for bytes in [
        fixture(16, None, 1, &[0; 2 * 9000]),
        flac_source(&directory, 9000),
    ] {
        std::fs::write(&input, bytes).unwrap();
        for checkpoints in 0.. {
            let output = directory.join("output.wav");
            let calls = Cell::new(0);
            let result = decode(&input, Some(&output), &|| {
                calls.set(calls.get() + 1);
                calls.get() > checkpoints
            });
            let _ = std::fs::remove_file(output);
            if calls.get() <= checkpoints {
                result.unwrap();
                assert!(checkpoints > 1, "{checkpoints}");
                break;
            }
            let error = result.unwrap_err();
            assert!(super::super::is_cancellation_error(&error), "{error}");
        }
    }
}

fn inspected(input: &Path, output: Option<&Path>) -> (Result<AudioInfo, String>, u64, u64) {
    DECODED.with(|total| total.set(0));
    let observed = mon_core::observation::Scope::enter("import", |_| {});
    let result = decode(input, output, &|| false);
    let (verified, _) = mon_core::observation::measurements();
    drop(observed);
    (result, verified, DECODED.with(|total| total.get()))
}

// 選択では、FLAC は検証の1回だけ、整数の WAV は0回の復号で済ませる。
#[test]
fn a_selection_reads_pcm_again_only_to_check_float_values() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().canonicalize().unwrap();
    let input = directory.join("input");
    let output = directory.join("output.wav");
    let flac = flac_source(&directory, 9000);
    let size = flac.len() as u64;
    for (bytes, verified, values) in [
        (flac, size, 0),
        (fixture(16, None, 1, &[0; 2 * 9000]), 0, 0),
        (fixture(32, Some(24), 1, &[0; 4 * 9000]), 0, 0),
        (fixture(32, None, 3, &[0; 4 * 9000]), 0, 9000),
    ] {
        std::fs::write(&input, bytes).unwrap();
        let (selected, reads, decoded) = inspected(&input, None);
        let selected = selected.unwrap();
        assert_eq!((selected.frames, reads, decoded), (9000, verified, values));
        // 変換では、今までどおり全フレームを書く。
        let (converted, reads, decoded) = inspected(&input, Some(&output));
        let converted = converted.unwrap();
        assert_eq!((converted.frames, reads, decoded), (9000, verified, 9000));
        std::fs::remove_file(&output).unwrap();
    }
}

#[test]
fn a_selection_still_refuses_damaged_sources() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().canonicalize().unwrap();
    let input = directory.join("input");
    let refused = |name: &str, bytes: &[u8]| {
        std::fs::write(&input, bytes).unwrap();
        assert!(decode(&input, None, &|| false).is_err(), "{name}");
    };
    let riff = |mut bytes: Vec<u8>| {
        let length = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&length.to_le_bytes());
        bytes
    };
    let wav = fixture(16, None, 1, &[1; 2 * 9000]);
    for end in [wav.len() - 1, wav.len() - 2, wav.len() / 2, 45, 44, 30] {
        refused("truncated", &wav[..end]);
        // RIFF の長さだけを、切れた容量に合わせた場合。
        refused("truncated data chunk", &riff(wav[..end].to_vec()));
    }
    refused("partial frame", &fixture(16, None, 1, &[0; 3]));
    let nan = [0.0f32, f32::NAN].map(f32::to_le_bytes).concat();
    refused("non-finite", &fixture(32, None, 3, &nan));

    let flac = flac_source(&directory, 9000);
    refused("truncated flac", &flac[..flac.len() - 9]);
    for (name, position) in [
        ("crc", flac.len() - 1),
        ("audio", flac.len() / 2),
        ("md5", 26),
        ("count", 25),
    ] {
        let mut broken = flac.clone();
        broken[position] ^= 1;
        refused(name, &broken);
    }
}
