//! Basic filesystem operations used by native adapters.
use std::{fs::File, io, path::Path};

/// Rebuild portable DB paths using native components before appending to an
/// extended-length Windows root (where '/' is a literal component character).
pub fn join(root: &Path, relative: impl AsRef<Path>) -> std::path::PathBuf {
    let mut result = root.to_path_buf();
    for component in relative.as_ref().components() {
        result.push(component.as_os_str());
    }
    result
}

pub fn read_exact_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(bytes, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < bytes.len() {
            let count = file.seek_read(&mut bytes[done..], offset + done as u64)?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            done += count;
        }
        Ok(())
    }
}

pub fn sync_file(path: &Path) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.write(true);
    options
        .open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())
}

pub fn current_owner() -> Result<u32, String> {
    #[cfg(unix)]
    {
        Ok(unsafe { libc::geteuid() })
    }
    #[cfg(windows)]
    {
        crate::windows_files::current_owner()
    }
}
pub fn private_directories(path: &Path, recursive: bool) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    crate::windows_files::set_private(path)?;
    Ok(())
}
/// 試験用：ファイルとフォルダーの実体。名前を変えても変わらない。
#[cfg(any(test, feature = "test-support"))]
pub fn file_id(file: &File) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let state = state(file)?;
    Ok((state.dev(), state.ino()))
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static SYNCED: std::cell::RefCell<Vec<(u64, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 試験用：このスレッドが前回の呼び出し以降に `sync_handle` で同期した実体。同期した順。
#[cfg(any(test, feature = "test-support"))]
pub fn take_synced() -> Vec<(u64, u64)> {
    SYNCED.with(|synced| synced.take())
}

pub fn sync_handle(file: &File) -> io::Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    if let Ok(id) = file_id(file) {
        SYNCED.with(|synced| synced.borrow_mut().push(id));
    }
    #[cfg(unix)]
    {
        file.sync_all()
    }
    #[cfg(windows)]
    {
        let path = crate::windows_files::path(file).map_err(io::Error::other)?;
        if file.metadata()?.is_dir() {
            crate::windows_files::sync_directory(&path).map_err(io::Error::other)
        } else {
            sync_file(&path).map_err(io::Error::other)
        }
    }
}
#[cfg(unix)]
pub type Metadata = std::fs::Metadata;
/// 実体・リンク数・サイズ・更新日時。所有者とアクセス権は持たない。開いて信頼した後の
/// 「変わっていないか」の比較に使う。
#[cfg(unix)]
pub type FileState = std::fs::Metadata;
#[cfg(windows)]
#[derive(Clone, Debug)]
pub struct FileState {
    inner: std::fs::Metadata,
    identity: crate::windows_files::Identity,
    links: u64,
}
#[cfg(windows)]
#[derive(Clone, Debug)]
pub struct Metadata {
    state: FileState,
    owner: u32,
    private: bool,
    others_can_write: bool,
}
/// Whether someone else may change the object: group or other write bits on Unix; on Windows,
/// an owner other than this user, SYSTEM or Administrators, or any right to change it granted
/// to another account. Reading is not considered: private contents require `mode() & 0o077`.
/// Use this only for public data such as downloaded models, where substitution is the risk.
pub fn others_can_write(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.mode() & 0o022 != 0
    }
    #[cfg(windows)]
    {
        metadata.others_can_write
    }
}
#[cfg(windows)]
impl std::ops::Deref for Metadata {
    type Target = FileState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
#[cfg(windows)]
impl std::ops::Deref for FileState {
    type Target = std::fs::Metadata;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
#[cfg(windows)]
impl FileState {
    pub fn dev(&self) -> u64 {
        self.identity.device
    }
    pub fn ino(&self) -> u64 {
        self.identity.inode
    }
    pub fn nlink(&self) -> u64 {
        self.links
    }
    pub fn mtime(&self) -> i64 {
        self.time(self.modified()).0
    }
    pub fn mtime_nsec(&self) -> i64 {
        self.time(self.modified()).1
    }
    fn time(&self, t: io::Result<std::time::SystemTime>) -> (i64, i64) {
        t.ok()
            .and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|v| (v.as_secs() as i64, v.subsec_nanos().into()))
            .unwrap_or((-1, 0))
    }
}
#[cfg(windows)]
impl Metadata {
    pub fn uid(&self) -> u32 {
        self.owner
    }
    pub fn mode(&self) -> u32 {
        let kind = if self.is_dir() {
            0o040000
        } else if self.is_file() {
            0o100000
        } else {
            0
        };
        kind | if self.private {
            if self.is_dir() {
                0o700
            } else {
                0o600
            }
        } else {
            0o777
        }
    }
}
pub trait MetadataSource {
    fn native_metadata(&self) -> io::Result<Metadata>;
}
impl<T: MetadataSource + ?Sized> MetadataSource for &T {
    fn native_metadata(&self) -> io::Result<Metadata> {
        (**self).native_metadata()
    }
}
impl<T: MetadataSource + ?Sized> MetadataSource for &mut T {
    fn native_metadata(&self) -> io::Result<Metadata> {
        (**self).native_metadata()
    }
}
impl MetadataSource for File {
    fn native_metadata(&self) -> io::Result<Metadata> {
        file_metadata(self)
    }
}
impl<T: MetadataSource + ?Sized> MetadataSource for std::sync::Arc<T> {
    fn native_metadata(&self) -> io::Result<Metadata> {
        self.as_ref().native_metadata()
    }
}
impl MetadataSource for Path {
    fn native_metadata(&self) -> io::Result<Metadata> {
        symlink_metadata(self)
    }
}
impl MetadataSource for std::path::PathBuf {
    fn native_metadata(&self) -> io::Result<Metadata> {
        symlink_metadata(self)
    }
}
pub fn metadata(value: &(impl MetadataSource + ?Sized)) -> io::Result<Metadata> {
    value.native_metadata()
}
/// `metadata` から所有者とアクセス権の取得を除いたもの。
pub fn state(file: &File) -> io::Result<FileState> {
    #[cfg(unix)]
    {
        file.metadata()
    }
    #[cfg(windows)]
    {
        let identity = crate::windows_files::Identity::file(file).map_err(io::Error::other)?;
        let links = crate::windows_files::identity(file)
            .map_err(io::Error::other)?
            .2
            .into();
        Ok(FileState {
            inner: file.metadata()?,
            identity,
            links,
        })
    }
}
fn file_metadata(file: &File) -> io::Result<Metadata> {
    #[cfg(unix)]
    {
        file.metadata()
    }
    #[cfg(windows)]
    {
        let (owner, private, others_can_write) =
            crate::windows_files::access_metadata(file).map_err(io::Error::other)?;
        Ok(Metadata {
            state: state(file)?,
            owner,
            private,
            others_can_write,
        })
    }
}
pub fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    #[cfg(unix)]
    {
        std::fs::symlink_metadata(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .access_mode(0x80 | 0x20000)
            .share_mode(7)
            .custom_flags(0x02000000 | 0x00200000)
            .open(path)?;
        metadata(&file)
    }
}
pub fn sync_directory(path: &Path) -> Result<(), String> {
    sync_directory_state(path).map(|_| ())
}
pub fn sync_directory_state(path: &Path) -> Result<crate::durability::NamespaceDurability, String> {
    #[cfg(unix)]
    {
        crate::durability::directory_sync_result(File::open(path).and_then(|f| f.sync_all()))
            .map_err(|e| e.to_string())
    }
    #[cfg(windows)]
    {
        crate::windows_files::sync_directory_state(path)
    }
}
pub fn sync_path(path: impl AsRef<Path>) -> Result<(), String> {
    let path = path.as_ref();
    if symlink_metadata(path).map_err(|e| e.to_string())?.is_dir() {
        sync_directory(path)
    } else {
        sync_file(path)
    }
}
pub fn remove_owned(path: &Path, observed: &Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current = std::fs::symlink_metadata(path)?;
        if current.dev() != observed.dev()
            || current.ino() != observed.ino()
            || current.created()? != observed.created()?
            || current.file_type() != observed.file_type()
            || (!current.is_dir() && current.nlink() != 1)
        {
            return Err(io::Error::other(
                "削除対象の実体・リンク数が変更されています",
            ));
        }
        if observed.is_dir() {
            std::fs::remove_dir(path)
        } else {
            std::fs::remove_file(path)
        }
    }
    #[cfg(windows)]
    {
        crate::windows_files::remove_owned(path, &observed.state.identity, observed.is_dir())
            .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod ownership_tests {
    #[test]
    fn stale_observations_and_shared_files_cannot_authorize_removal() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("owned");
        std::fs::write(&path, b"first").unwrap();
        let observed = super::symlink_metadata(&path).unwrap();
        std::fs::rename(&path, temp.path().join("retained")).unwrap();
        std::fs::write(&path, b"replacement").unwrap();
        assert!(super::remove_owned(&path, &observed).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
        let observed = super::symlink_metadata(&path).unwrap();
        std::fs::hard_link(&path, temp.path().join("alias")).unwrap();
        assert!(super::remove_owned(&path, &observed).is_err());
        std::fs::remove_file(temp.path().join("alias")).unwrap();
        let observed = super::symlink_metadata(&path).unwrap();
        super::remove_owned(&path, &observed).unwrap();
        assert!(!path.exists());
    }
}
