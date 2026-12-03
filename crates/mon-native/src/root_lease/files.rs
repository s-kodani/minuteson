//! File operations that preserve a verified startup-root identity.
use super::Identity;
use crate::fs::Metadata;
#[cfg(windows)]
use crate::windows_io::{self as libc, AsRawFd, FromRawFd, OsStrExt};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Component, Path},
};
#[cfg(unix)]
use std::{
    os::fd::{AsRawFd, FromRawFd},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};

#[cfg(unix)]
type Flags = i32;
#[cfg(windows)]
type Flags = u32;

pub fn absolute(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|p| p.len() > 4096 || p.contains('\0'))
        || path.components().any(|c| {
            !matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        })
    {
        return Err("起動設定の保存先には正規化した絶対パスが必要です".into());
    }
    Ok(())
}
pub fn directory(path: &Path) -> Result<Metadata, String> {
    absolute(path)?;
    let m = crate::fs::symlink_metadata(path)
        .map_err(|e| format!("保存先を確認できません。空の保存先へ切り替えません: {e}"))?;
    if !m.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != path {
        return Err("保存先の実体または親が変更されています。データを保持します".into());
    }
    Ok(m)
}
pub fn regular(m: &Metadata, private: bool) -> bool {
    m.is_file() && m.nlink() == 1 && (!private || m.mode() & 0o077 == 0)
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn meta(p: &Path) -> Result<Metadata, String> {
    crate::fs::symlink_metadata(p).map_err(err)
}
pub fn exists(p: &Path) -> Result<bool, String> {
    match crate::fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(err(e)),
    }
}
fn open_directory(p: &Path) -> Result<File, String> {
    let before = Identity::read(&directory(p)?)?;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(err)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    #[cfg(unix)]
    let fd = unsafe { libc::open(c.as_ptr(), flags, 0o600) };
    #[cfg(windows)]
    let fd = unsafe { libc::open(c.as_ptr(), flags) };
    if fd < 0 {
        return Err(err(std::io::Error::last_os_error()));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    if !before.matches(&crate::fs::metadata(&file).map_err(err)?) || !before.matches(&directory(p)?)
    {
        return Err("親フォルダーが変更されています".into());
    }
    Ok(file)
}
pub fn open_file(p: &Path, flags: Flags) -> Result<File, String> {
    if flags & libc::O_DIRECTORY != 0 {
        return open_directory(p);
    }
    let parent = p.parent().ok_or("親フォルダーがありません")?;
    let directory = open_directory(parent)?;
    let name = std::ffi::CString::new(p.file_name().ok_or("ファイル名がありません")?.as_bytes())
        .map_err(err)?;
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        Err(err(std::io::Error::last_os_error()))
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
pub fn create_directory(p: &Path) -> Result<(), String> {
    let parent = p.parent().ok_or("親フォルダーがありません")?;
    let directory = open_directory(parent)?;
    let name = std::ffi::CString::new(p.file_name().ok_or("フォルダー名がありません")?.as_bytes())
        .map_err(err)?;
    if unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(err(std::io::Error::last_os_error()));
    }
    crate::fs::sync_handle(&directory).map_err(err)
}
pub fn read_private(p: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut f = open_file(p, libc::O_RDONLY)?;
    let m = crate::fs::metadata(&f).map_err(err)?;
    if !regular(&m, true) || m.len() > limit {
        return Err("初期化記録の形式・権限が不正です".into());
    }
    let mut bytes = vec![];
    (&mut f)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 > limit || !Identity::read(&m)?.matches(&meta(p)?) {
        return Err("初期化記録が変更されています".into());
    }
    Ok(bytes)
}
pub fn write_new(p: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = open_file(p, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
    f.write_all(bytes)
        .and_then(|_| crate::fs::sync_handle(&f))
        .map_err(err)?;
    crate::fs::sync_path(p.parent().ok_or("親フォルダーがありません")?)
}
#[cfg(any(target_os = "macos", windows))]
pub fn rename(from: &Path, to: &Path, replace: bool) -> Result<(), String> {
    let a = from.parent().ok_or("移動元の親がありません")?;
    let b = to.parent().ok_or("移動先の親がありません")?;
    directory(a)?;
    directory(b)?;
    let af = open_file(a, libc::O_RDONLY | libc::O_DIRECTORY)?;
    let bf = open_file(b, libc::O_RDONLY | libc::O_DIRECTORY)?;
    let an = std::ffi::CString::new(from.file_name().ok_or("移動元が不正です")?.as_bytes())
        .map_err(err)?;
    let bn = std::ffi::CString::new(to.file_name().ok_or("移動先が不正です")?.as_bytes())
        .map_err(err)?;
    if unsafe {
        libc::renameatx_np(
            af.as_raw_fd(),
            an.as_ptr(),
            bf.as_raw_fd(),
            bn.as_ptr(),
            if replace { 0 } else { libc::RENAME_EXCL },
        )
    } != 0
    {
        return Err(err(std::io::Error::last_os_error()));
    }
    crate::fs::sync_handle(&af).map_err(err)?;
    crate::fs::sync_handle(&bf).map_err(err)
}
