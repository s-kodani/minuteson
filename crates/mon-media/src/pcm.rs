//! PCM format parsing, sample decoding, and read-only recorded-file verification.
use crate::wave;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

// CAF's flags are NOT AudioStreamBasicDescription's flags. See Apple's CAF
// specification: bit 0 = floating point, bit 1 = little endian.
// https://developer.apple.com/library/archive/documentation/MusicAudio/Reference/CAFSpec/CAF_spec/CAF_spec.html
#[derive(Clone, Debug)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u64,
    data_offset: u64,
    bytes_per_frame: u32,
    float: bool,
    little_endian: bool,
}

impl PcmFormat {
    pub fn decoded_flac(sample_rate: u32, channels: u32, frames: u64) -> Self {
        Self {
            sample_rate,
            channels,
            frames,
            data_offset: 0,
            bytes_per_frame: channels * 4,
            float: true,
            little_endian: true,
        }
    }

    pub fn bytes_per_frame(&self) -> u32 {
        self.bytes_per_frame
    }

    pub fn pcm_data_offset(&self) -> u64 {
        self.data_offset
    }
    pub fn is_voice_clip(&self) -> bool {
        self.sample_rate == 16_000
            && self.channels == 1
            && self.data_offset == 44
            && self.bytes_per_frame == 2
            && !self.float
            && self.little_endian
    }
    pub fn is_canonical_wav(&self) -> bool {
        self.sample_rate == 16000
            && self.channels == 1
            && matches!(self.data_offset, 44 | 80)
            && self.bytes_per_frame == 2
            && !self.float
            && self.little_endian
    }
    pub fn is_compact_recording_segment(&self) -> bool {
        self.data_offset == 68
            && self.sample_rate == 16000
            && self.channels == 1
            && self.bytes_per_frame == 2
            && !self.float
            && self.little_endian
    }
    pub fn is_raw_recording_segment(&self) -> bool {
        self.is_compact_recording_segment()
            || self.data_offset == 68
                && self.bytes_per_frame == self.channels * 4
                && self.float
                && self.little_endian
    }
}

pub fn wav_format(file: &mut (impl Read + Seek), size: u64) -> Result<PcmFormat, String> {
    let layout = wave::inspect(file, size)?;
    Ok(PcmFormat {
        sample_rate: 16000,
        channels: 1,
        frames: layout.frames,
        data_offset: layout.data_offset,
        bytes_per_frame: 2,
        float: false,
        little_endian: true,
    })
}

pub fn read_caf_format(file: &mut (impl Read + Seek), size: u64) -> Result<PcmFormat, String> {
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut header = [0_u8; 8];
    file.read_exact(&mut header).map_err(|e| e.to_string())?;
    if &header[..4] != b"caff" || header[4..6] != [0, 1] {
        return Err("対応するCAF音声ではありません".into());
    }
    let mut position = 8_u64;
    let mut format: Option<PcmFormat> = None;
    let mut data = None;
    for index in 0..4096 {
        if position == size {
            break;
        }
        if size.saturating_sub(position) < 12 {
            return Err("CAFチャンクのヘッダーが破損しています".into());
        }
        file.seek(SeekFrom::Start(position))
            .map_err(|e| e.to_string())?;
        let mut chunk = [0_u8; 12];
        file.read_exact(&mut chunk).map_err(|e| e.to_string())?;
        let length = i64::from_be_bytes(chunk[4..12].try_into().unwrap());
        let payload = position + 12;
        // Ready files have a finalized length; a -1 length is still being written.
        if length < 0 || length as u64 > size - payload {
            return Err("CAFチャンクの長さが不正または未確定です".into());
        }
        if index == 0 && &chunk[..4] != b"desc" {
            return Err("CAF音声形式の記述がありません".into());
        }
        match &chunk[..4] {
            b"desc" => {
                if format.is_some() || length != 32 {
                    return Err("CAF音声形式の記述が不正です".into());
                }
                let mut desc = [0_u8; 32];
                file.read_exact(&mut desc).map_err(|e| e.to_string())?;
                let rate = f64::from_be_bytes(desc[0..8].try_into().unwrap());
                let flags = u32::from_be_bytes(desc[12..16].try_into().unwrap());
                let bytes_per_frame = u32::from_be_bytes(desc[16..20].try_into().unwrap());
                let frames_per_packet = u32::from_be_bytes(desc[20..24].try_into().unwrap());
                let channels = u32::from_be_bytes(desc[24..28].try_into().unwrap());
                let bits = u32::from_be_bytes(desc[28..32].try_into().unwrap());
                let float = flags & 1 != 0;
                if &desc[8..12] != b"lpcm"
                    || flags & !3 != 0
                    || frames_per_packet != 1
                    || !rate.is_finite()
                    || !(8_000.0..=384_000.0).contains(&rate)
                    || rate.fract() != 0.0
                    || !(1..=8).contains(&channels)
                    || bytes_per_frame % channels != 0
                    || (float && !matches!((bits, bytes_per_frame / channels), (32, 4) | (64, 8)))
                    || (!float
                        && !matches!(
                            (bits, bytes_per_frame / channels),
                            (16, 2 | 4) | (24, 3 | 4) | (32, 4)
                        ))
                {
                    return Err("このCAFのPCM形式は再生に対応していません".into());
                }
                format = Some(PcmFormat {
                    sample_rate: rate as u32,
                    channels,
                    frames: 0,
                    data_offset: 0,
                    bytes_per_frame,
                    float,
                    little_endian: flags & 2 != 0,
                });
            }
            b"data" => {
                if data.is_some() || length < 4 {
                    return Err("CAF音声データが不正です".into());
                }
                data = Some((payload + 4, length as u64 - 4));
            }
            _ => {}
        }
        position = payload + length as u64;
    }
    if position != size {
        return Err("CAFチャンクが多すぎます".into());
    }
    let mut format = format.ok_or("CAF音声形式がありません")?;
    let (offset, bytes) = data.ok_or("CAF音声データがありません")?;
    if bytes == 0 || bytes % u64::from(format.bytes_per_frame) != 0 {
        return Err("CAF音声フレームが破損しています".into());
    }
    format.data_offset = offset;
    format.frames = bytes / u64::from(format.bytes_per_frame);
    Ok(format)
}

/// Reads newly captured PCM through a single file handle. The format, samples,
/// and hash are checked together with bounded memory.
/// The caller can observe the file check and each hashed block.
pub fn inspect_recorded_pcm(
    mut file: File,
    cancelled: &dyn Fn() -> bool,
    wav: bool,
    expected_pcm: Option<&str>,
    observe_file_check: fn(),
    observe_read: fn(usize),
) -> Result<(PcmFormat, u64, String), String> {
    let before = mon_native::fs::metadata(&file).map_err(|error| error.to_string())?;
    if !before.is_file() {
        return Err("録音音声が通常ファイルではありません".into());
    }
    let size = before.len();
    let modified = before.modified().map_err(|error| error.to_string())?;
    let format = if wav {
        wav_format(&mut file, size)?
    } else {
        read_caf_format(&mut file, size)?
    };
    let data_end = format.data_offset + format.frames * u64::from(format.bytes_per_frame);
    let sample_bytes = (format.bytes_per_frame / format.channels) as usize;
    file.rewind().map_err(|error| error.to_string())?;
    observe_file_check();
    let mut hasher = Sha256::new();
    let mut pcm_hasher = expected_pcm.map(|_| Sha256::new());
    let mut buffer = [0_u8; 65_536];
    let mut pending = Vec::with_capacity(buffer.len() + 8);
    let mut position = 0_u64;
    loop {
        if cancelled() {
            return Err(mon_core::cancellation::RECORDED_AUDIO_CHECK.into());
        }
        let count = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        let end = position
            .checked_add(count as u64)
            .filter(|end| *end <= size)
            .ok_or("録音音声が検証中に変更されました")?;
        hasher.update(&buffer[..count]);
        if let Some(pcm) = &mut pcm_hasher {
            let from = position.max(format.data_offset);
            let to = end.min(data_end);
            if from < to {
                pcm.update(&buffer[(from - position) as usize..(to - position) as usize]);
            }
        }
        observe_read(count);
        // Every supported integer bit pattern is finite. Floating-point samples
        // need a full check, including samples split by a hash block boundary.
        if format.float {
            let from = position.max(format.data_offset);
            let to = end.min(data_end);
            if from < to {
                pending.extend_from_slice(
                    &buffer[(from - position) as usize..(to - position) as usize],
                );
                let complete = pending.len() / sample_bytes * sample_bytes;
                for sample in pending[..complete].chunks_exact(sample_bytes) {
                    decode_sample(sample, &format)?;
                }
                pending.drain(..complete);
            }
        }
        position = end;
    }
    if let (Some(expected), Some(pcm)) = (expected_pcm, pcm_hasher) {
        if mon_core::hash::sha256_output_hex(pcm.finalize()) != expected {
            return Err("録音WAVの確定PCMと保存内容が一致しません".into());
        }
    }
    mon_native::file_verification::note_hashed(position);
    let after = mon_native::fs::metadata(&file).map_err(|error| error.to_string())?;
    if position != size
        || !pending.is_empty()
        || after.len() != size
        || after.modified().map_err(|error| error.to_string())? != modified
    {
        return Err("録音音声が検証中に変更されました".into());
    }
    Ok((
        format,
        size,
        mon_core::hash::sha256_output_hex(hasher.finalize()),
    ))
}

/// Decodes a frame-aligned PCM range into interleaved little-endian Float32.
pub fn decode_frames(input: &[u8], format: &PcmFormat) -> Result<Vec<u8>, String> {
    let sample_bytes = (format.bytes_per_frame / format.channels) as usize;
    let mut output = Vec::with_capacity(input.len() / sample_bytes * 4);
    for sample in input.chunks_exact(sample_bytes) {
        let value = decode_sample(sample, format)?;
        output.extend_from_slice(&value.to_le_bytes());
    }
    Ok(output)
}

fn decode_sample(bytes: &[u8], format: &PcmFormat) -> Result<f32, String> {
    let value = if format.float {
        match bytes.len() {
            4 => {
                (if format.little_endian {
                    f32::from_le_bytes(bytes.try_into().unwrap())
                } else {
                    f32::from_be_bytes(bytes.try_into().unwrap())
                }) as f64
            }
            8 => {
                if format.little_endian {
                    f64::from_le_bytes(bytes.try_into().unwrap())
                } else {
                    f64::from_be_bytes(bytes.try_into().unwrap())
                }
            }
            _ => unreachable!(),
        }
    } else {
        let mut packed = [0_u8; 4];
        if format.little_endian {
            packed[4 - bytes.len()..].copy_from_slice(bytes);
        } else {
            for (target, source) in packed[4 - bytes.len()..].iter_mut().zip(bytes.iter().rev()) {
                *target = *source;
            }
        }
        // Unpacked CAF integers are high aligned; packed samples are sign
        // extended by moving their most significant bit to i32's sign bit.
        f64::from(i32::from_le_bytes(packed)) / 2_147_483_648.0
    };
    if !value.is_finite() {
        return Err("音声に非有限のPCM値が含まれています".into());
    }
    Ok(value.clamp(-1.0, 1.0) as f32)
}
