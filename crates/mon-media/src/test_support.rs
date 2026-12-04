use crate::audio::VerifiedAudio;
use std::{fs::File, path::Path};

pub fn caf_audio_fixture(
    root: &Path,
    rate: u32,
    channels: u32,
    frames: usize,
) -> (VerifiedAudio, Vec<f32>) {
    // Exactly representable signed 24-bit values, including opposite channels.
    let samples: Vec<f32> = (0..frames)
        .flat_map(|i| {
            (0..channels).map(move |c| {
                (((i * 371 + c as usize * 179) % 16000) as i32 - 8000) as f32 / 8192.0
            })
        })
        .collect();
    let pcm: Vec<_> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let bytes = caf_fixture(rate, channels, 3, 32, 4, &pcm);
    let path = root.join("source.caf");
    std::fs::write(&path, &bytes).unwrap();
    (
        VerifiedAudio::open(
            File::open(path).unwrap(),
            bytes.len() as u64,
            &mon_core::hash::sha256_hex(&bytes),
        )
        .unwrap(),
        samples,
    )
}
pub fn open_audio_fixture(path: &Path) -> Result<VerifiedAudio, String> {
    let bytes = std::fs::read(path).unwrap();
    VerifiedAudio::open(
        File::open(path).unwrap(),
        bytes.len() as u64,
        &mon_core::hash::sha256_hex(&bytes),
    )
}

pub fn caf_fixture(
    rate: u32,
    channels: u32,
    flags: u32,
    bits: u32,
    bytes_per_sample: u32,
    samples: &[u8],
) -> Vec<u8> {
    let mut file = b"caff\0\x01\0\0desc".to_vec();
    file.extend_from_slice(&32_i64.to_be_bytes());
    file.extend_from_slice(&f64::from(rate).to_be_bytes());
    file.extend_from_slice(b"lpcm");
    for value in [flags, channels * bytes_per_sample, 1, channels, bits] {
        file.extend_from_slice(&value.to_be_bytes());
    }
    file.extend_from_slice(b"free");
    file.extend_from_slice(&3_i64.to_be_bytes());
    file.extend_from_slice(&[0; 3]); // CAF chunks have no RIFF-style padding.
    file.extend_from_slice(b"data");
    file.extend_from_slice(&(samples.len() as i64 + 4).to_be_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(samples);
    file
}

pub use crate::playback::output_frame;
#[cfg(any(unix, windows))]
pub use crate::recording_segments::maximum_prefix;

pub(crate) fn never_cancelled() -> bool {
    false
}

pub fn mp3_frames() -> Vec<u8> {
    // MPEG-1 Layer III、44.1 kHz、128 kbps の無音フレーム。
    let mut frame = [0; 417];
    frame[..4].copy_from_slice(&[255, 251, 144, 0]);
    frame.repeat(3)
}

pub fn apev2_tag(with_header: bool, value: &[u8]) -> Vec<u8> {
    let mut item = Vec::new();
    item.extend((value.len() as u32).to_le_bytes());
    item.extend(0_u32.to_le_bytes());
    item.extend_from_slice(b"Title\0");
    item.extend_from_slice(value);
    let block = |flags: u32| {
        let mut block = [0; 32];
        block[..8].copy_from_slice(b"APETAGEX");
        block[8..12].copy_from_slice(&2000_u32.to_le_bytes());
        block[12..16].copy_from_slice(&(32 + item.len() as u32).to_le_bytes());
        block[16..20].copy_from_slice(&1_u32.to_le_bytes());
        block[20..24].copy_from_slice(&flags.to_le_bytes());
        block
    };
    let mut tag = Vec::new();
    if with_header {
        tag.extend(block(0xa000_0000));
    }
    tag.extend_from_slice(&item);
    tag.extend(block(if with_header { 0x8000_0000 } else { 0 }));
    tag
}

pub fn id3v1_tag() -> [u8; 128] {
    let mut tag = [0; 128];
    tag[..3].copy_from_slice(b"TAG");
    tag
}
