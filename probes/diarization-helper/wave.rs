//! Reads the canonical meeting WAV (PCM16, mono, 16 kHz, RIFF or RF64) in
//! pieces, so a long recording is never held in memory as a whole.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const RATE: u32 = 16_000;

pub struct Audio {
    file: File,
    frames: u64,
    remaining: u64,
}

impl Audio {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        let invalid = || String::from("WAV is not 16kHz mono PCM16");
        let mut root = [0_u8; 12];
        file.read_exact(&mut root).map_err(|_| invalid())?;
        let rf64 = &root[..4] == b"RF64";
        if (!rf64 && &root[..4] != b"RIFF") || &root[8..] != b"WAVE" {
            return Err(invalid());
        }
        let mut position = 12_u64;
        let mut format_seen = false;
        let mut extended = None;
        // Canonical files hold ds64, fmt and data only; bound a damaged file.
        for _ in 0..64 {
            file.seek(SeekFrom::Start(position))
                .map_err(|e| e.to_string())?;
            let mut chunk = [0_u8; 8];
            file.read_exact(&mut chunk).map_err(|_| invalid())?;
            let mut length = u64::from(u32::from_le_bytes(chunk[4..].try_into().unwrap()));
            let payload = position + 8;
            match &chunk[..4] {
                b"ds64" if rf64 && length == 28 => {
                    let mut sizes = [0_u8; 16];
                    file.read_exact(&mut sizes).map_err(|_| invalid())?;
                    extended = Some(u64::from_le_bytes(sizes[8..].try_into().unwrap()));
                }
                b"fmt " if length == 16 => {
                    let mut format = [0_u8; 16];
                    file.read_exact(&mut format).map_err(|_| invalid())?;
                    if format[..4] != [1, 0, 1, 0]
                        || format[4..8] != RATE.to_le_bytes()
                        || format[8..12] != (RATE * 2).to_le_bytes()
                        || format[12..] != [2, 0, 16, 0]
                    {
                        return Err(invalid());
                    }
                    format_seen = true;
                }
                b"data" => {
                    if rf64 {
                        length = extended.ok_or_else(invalid)?;
                    }
                    if !format_seen || length == 0 || length % 2 != 0 || length > size - payload {
                        return Err(invalid());
                    }
                    file.seek(SeekFrom::Start(payload))
                        .map_err(|e| e.to_string())?;
                    return Ok(Self {
                        file,
                        frames: length / 2,
                        remaining: length / 2,
                    });
                }
                _ => {}
            }
            position = payload
                .checked_add(length)
                .and_then(|end| end.checked_add(length % 2))
                .filter(|end| *end < size)
                .ok_or_else(invalid)?;
        }
        Err(invalid())
    }

    pub fn seconds(&self) -> f64 {
        self.frames as f64 / f64::from(RATE)
    }

    /// Up to `max_frames` samples in the range -1..1, or `None` at the end.
    pub fn read(&mut self, max_frames: usize) -> Result<Option<Vec<f32>>, String> {
        let frames = self.remaining.min(max_frames as u64);
        if frames == 0 {
            return Ok(None);
        }
        let mut bytes = vec![0_u8; frames as usize * 2];
        self.file
            .read_exact(&mut bytes)
            .map_err(|e| e.to_string())?;
        self.remaining -= frames;
        Ok(Some(
            bytes
                .chunks_exact(2)
                .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0)
                .collect(),
        ))
    }
}
