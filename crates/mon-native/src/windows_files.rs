//! Windows handle-bound reads. Reparse points are rejected and pinned parents
//! deny delete sharing so a checked path cannot be redirected during use.
use std::fs::{File, OpenOptions};
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
};
mod security;
#[cfg(test)]
mod tests;
#[cfg(any(test, feature = "test-support"))]
pub use security::access_checks;
pub use security::current_sid;
pub use security::set_private;
pub fn security_metadata(file: &File) -> Result<(u32, bool), String> {
    security::metadata(file)
}
/// Owner identifier, whether no other user has any access, and whether another user can write.
pub(crate) fn access_metadata(file: &File) -> Result<(u32, bool, bool), String> {
    security::access(file)
}
pub fn current_owner() -> Result<u32, String> {
    security::current_owner()
}

/// Persistent NTFS identity. Paths, timestamps and hashes alone never grant
/// authority to remove a file. Keep this local; portable archives omit it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
    pub birth_seconds: u64,
    pub birth_nanos: u32,
}
impl Identity {
    pub fn file(file: &File) -> Result<Self, String> {
        let (volume, index, _) = identity(file)?;
        let birth = file
            .metadata()
            .map_err(|e| e.to_string())?
            .created()
            .map_err(|e| e.to_string())?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            device: volume.into(),
            inode: index,
            birth_seconds: birth.as_secs(),
            birth_nanos: birth.subsec_nanos(),
        })
    }
    pub fn at(path: &Path) -> Result<Self, String> {
        let file = open_metadata(path)?;
        Self::file(&file)
    }
}
pub fn open_metadata(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .access_mode(0x80 | 0x20000)
        .share_mode(7)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .map_err(|e| e.to_string())?;
    identity(&file)?;
    Ok(file)
}
pub fn available(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    let _parents = parents(path)?;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut bytes = 0;
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(bytes)
}
pub fn sync_directory(path: &Path) -> Result<(), String> {
    sync_directory_state(path).map(|_| ())
}
pub fn sync_directory_state(path: &Path) -> Result<crate::durability::NamespaceDurability, String> {
    let _parents = parents(path)?;
    let held = directory(path)?;
    let expected = Identity::file(&held)?;
    // Ordinary users/filesystems may reject directory flushes. Retain the
    // opened read handle and return an explicit weaker namespace guarantee.
    let opened = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(7)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path);
    let result = match opened {
        Ok(file) => {
            if !file.metadata().map_err(|e| e.to_string())?.is_dir()
                || Identity::file(&file)? != expected
            {
                return Err("同期するフォルダーの実体が変更されています".into());
            }
            file.sync_all()
        }
        Err(error) => Err(error),
    };
    let durability =
        crate::durability::windows_directory_sync_result(result).map_err(|e| e.to_string())?;
    if Identity::at(path)? != expected || Identity::file(&held)? != expected {
        return Err("同期するフォルダーの実体が変更されています".into());
    }
    Ok(durability)
}

pub fn local_ntfs(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetVolumeInformationW, GetVolumePathNameW,
    };
    let input: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut root = vec![0u16; 32768];
    if unsafe { GetVolumePathNameW(input.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let drive = unsafe { GetDriveTypeW(root.as_ptr()) };
    let mut fs = [0u16; 32];
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    let len = fs.iter().position(|c| *c == 0).unwrap_or(fs.len());
    if ok == 0 || !matches!(drive, 2 | 3) || String::from_utf16_lossy(&fs[..len]) != "NTFS" {
        return Err("会議保存先は書込み可能なローカルNTFS領域を選択してください。ネットワーク・未対応形式は使用できません".into());
    }
    Ok(())
}
/// Remove one exact previously-owned object through its handle. Never follows
/// reparse points, traverses unknown trees, or deletes a replacement by name.
pub fn remove_owned(path: &Path, expected: &Identity, is_directory: bool) -> Result<(), String> {
    remove_owned_with(path, expected, is_directory, false, |_| Ok(()))
}

pub fn remove_owned_checked(
    path: &Path,
    expected: &Identity,
    is_directory: bool,
    check: impl FnOnce(&File) -> Result<(), String>,
) -> Result<(), String> {
    remove_owned_with(path, expected, is_directory, true, check)
}

fn remove_owned_with(
    path: &Path,
    expected: &Identity,
    is_directory: bool,
    checked: bool,
    check: impl FnOnce(&File) -> Result<(), String>,
) -> Result<(), String> {
    let _parent = parents(path.parent().ok_or("削除対象の親がありません")?)?;
    remove_pinned(path, expected, is_directory, checked, check)
}

/// 呼び出し側が親を固定している間の削除。
fn remove_pinned(
    path: &Path,
    expected: &Identity,
    is_directory: bool,
    checked: bool,
    check: impl FnOnce(&File) -> Result<(), String>,
) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfoEx, SetFileInformationByHandle, FILE_DISPOSITION_INFO_EX,
    };
    let file = OpenOptions::new()
        .access_mode(0x10000 | 0x80 | if checked { 0x20000 } else { 0 })
        .share_mode(if checked { 1 } else { 3 })
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .map_err(|e| e.to_string())?;
    let m = file.metadata().map_err(|e| e.to_string())?;
    if Identity::file(&file)? != *expected
        || m.is_dir() != is_directory
        || (!is_directory && identity(&file)?.2 != 1)
    {
        return Err("削除対象の実体・種類・リンク数が変更されています".into());
    }
    check(&file)?;
    // Windows 11 + NTFS: unlink the checked name immediately while a read-only
    // proof handle remains open. Legacy delete-pending would make recovery's
    // post-delete absence check return ACCESS_DENIED until that handle closes.
    let info = FILE_DISPOSITION_INFO_EX { Flags: 0x1 | 0x2 };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// 1つのフォルダーのファイルを続けて開く・削除する間の固定。親の列を開くのは
/// ファイルの数によらず、固定するときの1回だけになる。
pub struct PinnedFiles {
    path: PathBuf,
    _parents: Vec<File>,
}
impl PinnedFiles {
    /// `held` は開いてあるフォルダー。名前ではなく、その実体のパスを固定する。
    pub fn new(held: &File) -> Result<Self, String> {
        let path = self::path(held)?;
        let parents = parents(&path)?;
        Ok(Self {
            path,
            _parents: parents,
        })
    }
    fn child(&self, leaf: &str) -> Result<PathBuf, String> {
        if leaf.is_empty() || leaf.contains(['/', '\\', ':', '\0']) || matches!(leaf, "." | "..") {
            return Err("不正なパス要素です".into());
        }
        Ok(self.path.join(leaf))
    }
    /// 読み取り用に開く。無ければ `None`。リンクと複数の名前を持つファイルは拒む。
    pub fn open(&self, leaf: &str) -> Result<Option<File>, String> {
        let file = match OpenOptions::new()
            .read(true)
            .share_mode(7)
            .custom_flags(0x00200000)
            .open(self.child(leaf)?)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        if !file.metadata().map_err(|e| e.to_string())?.is_file() || identity(&file)?.2 != 1 {
            return Err("リンクではない単一所有の通常ファイルが必要です".into());
        }
        Ok(Some(file))
    }
    /// `remove_owned` と同じ条件で削除する。
    pub fn remove(&self, leaf: &str, expected: &Identity) -> Result<(), String> {
        remove_pinned(&self.child(leaf)?, expected, false, false, |_| Ok(()))
    }
}

pub fn identity(file: &File) -> Result<(u32, u64, u32), String> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if info.dwFileAttributes & 0x400 != 0 {
        return Err("リンク・再解析ポイントは利用できません".into());
    }
    Ok((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        info.nNumberOfLinks,
    ))
}
pub fn path(file: &File) -> Result<PathBuf, String> {
    let mut buffer = vec![0u16; 32768];
    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    if n == 0 || n >= buffer.len() {
        return Err("ファイルの実体パスを取得できません".into());
    }
    use std::os::windows::ffi::OsStringExt;
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..n])))
}
#[cfg(any(test, feature = "test-support"))]
thread_local! { static DIRECTORY_OPENS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
/// このスレッドで `directory` がフォルダーを開いた回数（親の固定を含む）。
#[cfg(any(test, feature = "test-support"))]
pub fn directory_opens() -> u64 {
    DIRECTORY_OPENS.with(std::cell::Cell::get)
}
pub fn directory(path: &Path) -> Result<File, String> {
    #[cfg(any(test, feature = "test-support"))]
    DIRECTORY_OPENS.with(|count| count.set(count.get() + 1));
    let file = OpenOptions::new()
        .read(true)
        .share_mode(3)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_dir() {
        return Err("通常のフォルダーが必要です".into());
    }
    identity(&file)?;
    Ok(file)
}
pub fn parents(path: &Path) -> Result<Vec<File>, String> {
    if !path.is_absolute() {
        return Err("絶対パスが必要です".into());
    }
    let mut current = PathBuf::new();
    let mut result = Vec::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => current.push(part),
            Component::Normal(name) => {
                current.push(name);
                result.push(directory(&current)?);
            }
            _ => return Err("不正なパス要素です".into()),
        }
    }
    if result.is_empty() {
        result.push(directory(&current)?);
    }
    Ok(result)
}
pub fn read(path: &Path, mutable: bool) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(if mutable { 7 } else { 1 })
        .custom_flags(0x00200000)
        .open(path)
        .map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() || identity(&file)?.2 != 1 {
        return Err("リンクではない単一所有の通常ファイルが必要です".into());
    }
    Ok(file)
}

/// Read immutable application resources. Windows can hard-link files shared by
/// MSIX packages; only the calling process's OS-reported package may use that
/// exception. Ordinary user data and unpackaged installs retain `read`'s rules.
pub fn read_bundled(path: &Path) -> Result<(File, Vec<File>), String> {
    read_bundled_in_package(path, current_package_path()?.as_deref())
}

fn current_package_path() -> Result<Option<PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::GetCurrentPackagePath,
    };
    let mut size = 0;
    let status = unsafe { GetCurrentPackagePath(&mut size, std::ptr::null_mut()) };
    if status == APPMODEL_ERROR_NO_PACKAGE {
        return Ok(None);
    }
    if status != ERROR_INSUFFICIENT_BUFFER || !(2..=32768).contains(&size) {
        return Err("アプリパッケージの場所を取得できません".into());
    }
    let mut buffer = vec![0; size as usize];
    let status = unsafe { GetCurrentPackagePath(&mut size, buffer.as_mut_ptr()) };
    if status != ERROR_SUCCESS
        || size < 2
        || size as usize > buffer.len()
        || buffer[size as usize - 1] != 0
        || buffer[..size as usize - 1].contains(&0)
    {
        return Err("アプリパッケージの場所を取得できません".into());
    }
    Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..size as usize - 1],
    ))))
}

fn read_bundled_in_package(
    candidate: &Path,
    package: Option<&Path>,
) -> Result<(File, Vec<File>), String> {
    let Some(package) = package else {
        let pins = parents(candidate.parent().ok_or("親がありません")?)?;
        return Ok((read(candidate, false)?, pins));
    };
    // Start at the package root: its WindowsApps parent need not grant directory
    // listing access. The root comes from Windows, never a caller's setting.
    let package_pin = directory(package)?;
    let package_path = path(&package_pin)?;
    let relative = candidate
        .strip_prefix(&package_path)
        .or_else(|_| candidate.strip_prefix(package))
        .map_err(|_| "同梱素材は現在のアプリパッケージ内に必要です")?;
    let components: Vec<_> = relative.components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("同梱素材のパスが不正です".into());
    }
    let mut pins = vec![package_pin];
    let mut parent = package_path.clone();
    for part in &components[..components.len() - 1] {
        parent.push(part.as_os_str());
        pins.push(directory(&parent)?);
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(candidate)
        .map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() || identity(&file)?.2 == 0 {
        return Err("同梱素材は通常ファイルで指定してください".into());
    }
    // Bind the exception to the opened object, not merely a path prefix.
    let actual = path(&file)?;
    if actual != package_path.join(relative)
        || !actual.starts_with(&package_path)
        || path(&pins[0])? != package_path
    {
        return Err("同梱素材の実体がアプリパッケージ内にありません".into());
    }
    Ok((file, pins))
}
pub fn ordinary(metadata: &std::fs::Metadata) -> bool {
    metadata.file_attributes() & 0x400 == 0
}
