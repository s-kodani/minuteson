//! Native directory and file operations for reviewed model placement.
use crate::inspection::Report;
use crate::package::Source;
use mon_contracts::Role;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;

#[cfg(unix)]
pub mod fs;
#[cfg(windows)]
#[path = "files/fs_windows.rs"]
pub mod fs;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryIdentity([u64; 3]);
impl DirectoryIdentity {
    pub fn same_persistent(&self, current: &Self) -> bool {
        let [device, inode, birth] = self.0;
        let [current_device, current_inode, current_birth] = current.0;
        mon_native::identity::matches_persistent_identity(
            (device, inode, birth),
            (current_device, current_inode, current_birth),
            cfg!(target_os = "macos"),
        )
    }
}
pub fn directory_identity(file: &std::fs::File) -> Result<DirectoryIdentity, String> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let metadata = mon_native::fs::metadata(file).map_err(|e| e.to_string())?;
    if !metadata.is_dir() {
        return Err("モデル保存領域がフォルダーではありません".into());
    }
    let birth = metadata
        .created()
        .map_err(|e| e.to_string())?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos()
        .try_into()
        .map_err(|_| "フォルダー作成時刻が範囲外です")?;
    Ok(DirectoryIdentity([metadata.dev(), metadata.ino(), birth]))
}

/// Reject a managed model folder or file that someone else may change. Models are public
/// downloads, so reading them is harmless; only substitution matters. Nothing is rewritten.
pub fn require_closed_to_writers(path: &Path) -> Result<(), String> {
    let metadata = mon_native::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if mon_native::fs::others_can_write(&metadata) {
        return Err("モデル配置先の実体・権限が不正です".into());
    }
    Ok(())
}

pub fn check_cancelled(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("モデル配置を中断しました。未完了の配置は保全します".into())
    } else {
        Ok(())
    }
}

pub fn copy_package(
    source: &Path,
    expected: &Report,
    destination: &fs::Directory,
    manifest_bytes: Option<&[u8]>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let mut sources = Vec::new();
    if let Some(bytes) = manifest_bytes {
        check_cancelled(cancelled)?;
        if bytes.len() > 65_536 || mon_core::hash::sha256_hex(bytes) != expected.manifest_hash {
            return Err("確認した画面の構成とコピーするmanifestが一致しません".into());
        }
        let (mut output, parent) = destination.create(crate::manifest::MANIFEST)?;
        output.write_all(bytes).map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        parent.sync()?;
    }
    for (relative, size, hash, _executable) in std::iter::once((
        crate::manifest::MANIFEST,
        None,
        expected.manifest_hash.as_str(),
        false,
    ))
    .chain(expected.files.iter().map(|f| {
        (
            f.relative_path.as_str(),
            Some(f.actual_size),
            f.actual_hash.as_str(),
            f.role == Role::Executable,
        )
    })) {
        if relative == crate::manifest::MANIFEST && manifest_bytes.is_some() {
            continue;
        }
        check_cancelled(cancelled)?;
        destination.verify()?;
        let mut input = Source::open(&source, relative)?;
        let (mut output, parent) = destination.create(relative)?;
        let mut digest = Sha256::new();
        let mut count = 0_u64;
        let mut buffer = [0_u8; 65_536];
        loop {
            check_cancelled(cancelled)?;
            let n = input.file.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            count = count
                .checked_add(n as u64)
                .ok_or("モデルコピー容量が範囲外です")?;
            if count > size.unwrap_or(65_536) {
                return Err("コピー中にモデルファイルが増大しました".into());
            }
            output.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
            digest.update(&buffer[..n]);
        }
        if size.is_some_and(|s| s != count)
            || mon_core::hash::sha256_output_hex(digest.finalize()) != hash
        {
            return Err("コピー中に確認済みモデルの容量・SHAが変わりました".into());
        }
        input.verify()?;
        #[cfg(unix)]
        output
            .set_permissions(std::fs::Permissions::from_mode(if _executable {
                0o700
            } else {
                0o600
            }))
            .map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        parent.sync()?;
        destination.verify()?;
        sources.push(input);
    }
    check_cancelled(cancelled)?;
    for source in sources {
        source.verify()?;
    }
    destination.sync()
}

#[cfg(test)]
mod tests;
