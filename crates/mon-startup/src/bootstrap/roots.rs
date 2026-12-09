use super::StartupStorageError;
use mon_native::root_lease::{
    files::{directory, regular},
    Identity,
};
#[cfg(windows)]
use mon_native::windows_io as libc;
use mon_storage::storage::Storage;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub(super) fn capacity(parent: &Path) -> Result<u64, String> {
    crate::windows_files::available(parent)
}
#[cfg(unix)]
// libc の statvfs の型の幅は OS で違う（macOS の f_frsize は u64、Linux などでは別の幅）。
// OS をまたいで同じ式にするため、同じ型への変換を許す。
#[allow(clippy::unnecessary_cast)]
pub(super) fn capacity(parent: &Path) -> Result<u64, String> {
    let path = std::ffi::CString::new(parent.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let stat = unsafe { stat.assume_init() };
    (stat.f_bavail as u64)
        .checked_mul(stat.f_frsize as u64)
        .filter(|n| *n <= 9_007_199_254_740_991)
        .ok_or_else(|| "保存先容量が範囲外です".into())
}

/// Only local writable filesystems are candidates. This is not a throughput
/// qualification or proof of power-loss behavior. Network roots are rejected.
#[cfg(windows)]
pub fn local(path: &Path) -> Result<(), String> {
    mon_native::windows_files::local_ntfs(path)
}
#[cfg(unix)]
pub fn local(path: &Path) -> Result<(), String> {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(c.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let info = unsafe { info.assume_init() };
    let kind = info
        .f_fstypename
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as u8)
        .collect::<Vec<_>>();
    if !mount_supported(info.f_flags, &kind) {
        return Err("会議保存先は検証対象の書込可能なローカルAPFS領域に限定します".into());
    }
    Ok(())
}
#[cfg(unix)]
pub(super) fn mount_supported(flags: u32, kind: &[u8]) -> bool {
    flags & libc::MNT_LOCAL as u32 != 0 && flags & libc::MNT_RDONLY as u32 == 0 && kind == b"apfs"
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Root {
    pub path: PathBuf,
    pub directory: Identity,
    pub database: Identity,
}
impl Root {
    pub fn same_persistent(&self, current: &Self) -> bool {
        self.path == current.path
            && self.directory.same_persistent(&current.directory)
            && self.database.same_persistent(&current.database)
    }

    pub fn admit(&self) -> Result<Self, String> {
        let current = Self::metadata(&self.path)?;
        if !self.same_persistent(&current) {
            return Err("登録したフォルダーまたは会議データのファイルが現在のものと一致しません。保存先を確認してください。".into());
        }
        Ok(current)
    }

    pub fn metadata(path: &Path) -> Result<Self, String> {
        Self::startup_metadata(path).map_err(Into::into)
    }

    fn startup_metadata(path: &Path) -> Result<Self, StartupStorageError> {
        let (root, len) = Self::identity_metadata(path)?;
        if len < 100 {
            return Err(StartupStorageError::MeetingDatabase(
                "登録済みDBのヘッダーを読めません。新しいDBにしません".into(),
            ));
        }
        Ok(root)
    }

    pub fn identity_metadata(path: &Path) -> Result<(Self, u64), String> {
        let d = directory(path)?;
        local(path)?;
        let m = mon_native::fs::symlink_metadata(path.join("meetings.sqlite3"))
            .map_err(|e| format!("登録済みDBがありません。新しいDBは作成しません: {e}"))?;
        if !regular(&m, false) {
            return Err("会議DBは単独の通常ファイルである必要があります".into());
        }
        Ok((
            Self {
                path: path.into(),
                directory: Identity::read(&d)?,
                database: Identity::read(&m)?,
            },
            m.len(),
        ))
    }
    // Only before SQLite opens this database (or for an inactive copy).
    // Closing ANY descriptor for a live database drops this process's POSIX
    // locks, even if SQLite owns another descriptor for the same inode.
    pub fn inspect(path: &Path) -> Result<Self, String> {
        Self::inspect_for_startup(path).map_err(Into::into)
    }

    pub fn inspect_for_startup(path: &Path) -> Result<Self, StartupStorageError> {
        let root = Self::startup_metadata(path)?;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path.join("meetings.sqlite3"))
            .map_err(|e| e.to_string())?;
        if !root
            .database
            .matches(&mon_native::fs::metadata(&file).map_err(|e| e.to_string())?)
        {
            return Err("会議DBが確認中に差し替えられています".into());
        }
        // SQLite treats a zero-byte file as a new database. Reject it BEFORE
        // Storage opens it, not after initialization has created empty tables.
        // Header checks are not a replacement for SQLite integrity or schema admission.
        let mut header = [0u8; 100];
        file.read_exact(&mut header)
            .map_err(|e| format!("登録済みDBのヘッダーを読めません。新しいDBにしません: {e}"))?;
        if &header[..16] != b"SQLite format 3\0"
            || !matches!(header[18], 1 | 2)
            || !matches!(header[19], 1 | 2)
        {
            root.verify()?;
            return Err(StartupStorageError::MeetingDatabase(
                "登録済みDBのヘッダーが不正です。自動初期化しません".into(),
            ));
        }
        root.verify()?;
        Ok(root)
    }
    pub fn bound(storage: &Storage) -> Result<Self, String> {
        storage.verify_bootstrap_database()?;
        let root = Self::metadata(storage.root())?;
        storage.verify_bootstrap_database()?;
        Ok(root)
    }
    pub fn verify(&self) -> Result<(), String> {
        // Runtime checks verify identity without reopening the SQLite inode.
        // Startup still inspects the header before Storage opens; binding a
        // live Storage verifies it through its retained database descriptor.
        if Self::metadata(&self.path)? != *self {
            return Err(
                "登録したフォルダーまたは会議データのファイルが現在のものと一致しません。保存先を確認してください。".into(),
            );
        }
        Ok(())
    }
}
