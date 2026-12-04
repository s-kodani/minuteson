use super::*;
use std::fs::{Metadata, OpenOptions};
use std::ops::Deref;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

/// 内容は受領証やハッシュで照合する。NTFS の ChangeTime は音声の変更を示すとは限らない。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct AudioStamp {
    identity: Identity,
    size: u64,
    last_write: u64,
}

#[cfg(test)]
mod tests;

impl AudioStamp {
    pub(super) fn read(file: &File) -> Result<Self, String> {
        let identity = Identity::file(file)?;
        let metadata: Metadata = file.metadata().map_err(|error| error.to_string())?;
        Ok(Self {
            identity,
            size: metadata.len(),
            last_write: metadata.last_write_time(),
        })
    }

    pub(super) fn require(&self, file: &File) -> Result<(), String> {
        if *self != Self::read(file)? {
            return Err("音声保存確定証拠が検証後に変更されています".into());
        }
        Ok(())
    }
}

/// 親の改名と、音声本体への外部書き込み・削除を検証中から DB 確定まで防ぐ。
pub(super) struct PinnedWav {
    pub(super) file: File,
    _parents: Vec<File>,
}

impl Deref for PinnedWav {
    type Target = File;

    fn deref(&self) -> &File {
        &self.file
    }
}

impl PinnedWav {
    pub(super) fn open(directory: &Directory, leaf: &str, writable: bool) -> Result<Self, String> {
        if !leaf.ends_with(".wav") || leaf.contains(['/', '\\', ':', '\0']) {
            return Err("録音WAVの名前が不正です".into());
        }
        let parents = crate::windows_files::parents(&directory.path)?;
        directory.verify()?;
        let file = OpenOptions::new()
            .read(true)
            .write(writable)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(directory.path.join(leaf))
            .map_err(|error| error.to_string())?;
        Identity::file(&file)?;
        Ok(Self {
            file,
            _parents: parents,
        })
    }

    pub(super) fn header(&self) -> Result<[u8; 80], String> {
        let mut header = [0; 80];
        crate::native_fs::read_exact_at(&self.file, &mut header, 0)
            .map_err(|error| error.to_string())?;
        Ok(header)
    }

    pub(super) fn repair(
        &mut self,
        original_header: &[u8; 80],
        header: &[u8],
        size: u64,
        expected_pcm: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if self.header()? != *original_header {
            return Err("録音WAVの修復前にヘッダーが変更されました".into());
        }
        // 読み取り用ハンドルを解放してから開き直したため、書く前に確定済み PCM を再検証する。
        let mut hasher = Sha256::new();
        let mut buffer = [0_u8; 65536];
        let mut offset = 80;
        while offset < size {
            if cancelled() {
                return Err("録音WAVの修復を停止しました".into());
            }
            let count = (size - offset).min(buffer.len() as u64) as usize;
            crate::native_fs::read_exact_at(&self.file, &mut buffer[..count], offset)
                .map_err(|error| error.to_string())?;
            hasher.update(&buffer[..count]);
            offset += count as u64;
        }
        if mon_core::hash::sha256_output_hex(hasher.finalize()) != expected_pcm {
            return Err("録音WAVの修復前に確定PCMが変更されました".into());
        }
        self.file.set_len(size).map_err(|error| error.to_string())?;
        self.file.rewind().map_err(|error| error.to_string())?;
        self.file
            .write_all(header)
            .map_err(|error| error.to_string())?;
        self.file.sync_all().map_err(|error| error.to_string())
    }

    pub(super) fn require_hash(
        &self,
        expected: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), String> {
        let file = self.file.try_clone().map_err(|error| error.to_string())?;
        let (_, _, hash) = crate::audio::inspect_recorded_wav(file, cancelled)?;
        if hash != expected {
            return Err("救出WAVの内容が検証後に変更されました".into());
        }
        Ok(())
    }
}
