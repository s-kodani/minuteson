//! Private WAL inspection copies live outside the inspected meeting tree.
//! Production callers hold and verify the selected bootstrap's OS lock.
//! The existing inode journal records empty files BEFORE any copied payload.
use super::backup::scratch::{self, Registry, Stage};
#[cfg(windows)]
use mon_native::windows_io as libc;
use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
// 子モジュールの試験が `use super::*` 経由で使う。
#[cfg(all(test, unix))]
use std::os::unix::fs::DirBuilderExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;

const NAME: &str = mon_native::layout::READ_CACHE;

fn open(config: &Path, create: bool) -> Result<Option<Arc<Registry>>, String> {
    if !config.is_absolute() || config.canonicalize().map_err(|e| e.to_string())? != config {
        return Err("読取用一時領域の起動設定の親が変更されています".into());
    }
    let path = config.join(NAME);
    open_in_root(config, &path, create).map_err(|error| {
        format!(
            "読取用一時コピーの確認を続けられません。\n対象（起動設定内）: {}\n\
             元の会議DB・WAL・音声を削除・初期化したり、空の会議保存先へ変更したりしないでください。\n\
             この対象や台帳も、一時という名前だけで削除・移動・上書きしないでください。\n\
             所有不明・リンク・差し替えがある場合、残った内容を確認担当者へ伝え、所有と必要性を確認するまで保持してください。共有前に個人情報を確認してください。\n\
             原因の確認後に明示的に再起動してください。再起動は検査の再実行であり、修復成功の保証ではありません。\n\
             元の診断: {error}",
            path.display()
        )
    })
}

fn open_in_root(config: &Path, path: &Path, create: bool) -> Result<Option<Arc<Registry>>, String> {
    let new = match crate::native_fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !create {
                return Ok(None);
            }
            crate::native_fs::private_directories(path, false)?;
            crate::native_fs::sync_path(config)?;
            true
        }
        Ok(_) => false,
        Err(e) => return Err(e.to_string()),
    };
    let metadata = crate::native_fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_dir()
        || metadata.mode() & 0o077 != 0
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("読取用一時領域の実体・非公開権限が不正です。既存対象を保持します".into());
    }
    // An initialization gap contains no payload. Do not adopt that directory,
    // unknown content, or a marker/name pattern as permission to erase files.
    if !new && crate::native_fs::symlink_metadata(path.join(".mon-scratch.sqlite3")).is_err() {
        return Err("読取用一時領域の所有台帳がありません。既存対象を保持します".into());
    }
    let registry = Registry::open(path)?;
    registry.require_no_attention()?;
    Ok(Some(registry))
}

pub fn recover(config: &Path) -> Result<(), String> {
    drop(open(config, false)?);
    Ok(())
}

pub struct Snapshot {
    stage: Stage,
}
impl Snapshot {
    pub fn create(config: &Path) -> Result<Self, String> {
        let registry = open(config, true)?.ok_or("読取用一時領域がありません")?;
        Ok(Self {
            stage: registry.stage()?,
        })
    }
    pub(crate) fn path(&self) -> &Path {
        self.stage.path()
    }
    #[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
    pub fn path_for_test(&self) -> &Path {
        self.path()
    }
    pub(crate) fn create_file(&self, name: &str) -> Result<File, String> {
        if !matches!(
            name,
            "meetings.sqlite3"
                | mon_native::layout::DATABASE_WAL
                | mon_native::layout::DATABASE_SHM
        ) {
            return Err("読取用コピーへ未知の制御ファイルを採用しません".into());
        }
        let path = self.path().join(name);
        scratch::check_creation(&path)?;
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(&path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        crate::windows_files::set_private(&path)?;
        scratch::record_file(&path, &file)?;
        crate::native_fs::sync_path(self.path())?;
        Ok(file)
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests;
