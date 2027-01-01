//! A process-held lock and identity proof for the local meeting database root.
use crate::fs::Metadata;
#[cfg(windows)]
use crate::windows_io as libc;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
};

pub mod files;
pub mod placement;
use files::{directory, exists, meta, open_file, regular, write_new};

pub const DATABASE: &str = "meetings.sqlite3";
pub const LOCK_FILE: &str = ".mon-startup-reset.lock";
pub const RESET_PENDING: &str = ".mon-startup-reset.pending";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
    pub birth_ns: u64,
}
impl Identity {
    pub fn read(m: &Metadata) -> Result<Self, String> {
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
            birth_ns: m
                .created()
                .map_err(|e| e.to_string())?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos()
                .try_into()
                .map_err(|_| "保存先の実体時刻が範囲外です")?,
        })
    }
    pub fn matches(&self, m: &Metadata) -> bool {
        Self::read(m).is_ok_and(|i| i == *self)
    }
    pub fn tuple(&self) -> (u64, u64, u64) {
        (self.device, self.inode, self.birth_ns)
    }
    pub fn same_persistent(&self, current: &Self) -> bool {
        crate::identity::matches_persistent_identity(
            self.tuple(),
            current.tuple(),
            cfg!(target_os = "macos"),
        )
    }
    /// 保存済み証拠を照合し、操作中の厳密な再確認に使う現在値を返す。
    pub fn admit(&self, metadata: &Metadata, changed: &str) -> Result<Self, String> {
        let current = Self::read(metadata)?;
        if !self.same_persistent(&current) {
            return Err(changed.into());
        }
        Ok(current)
    }
}

pub struct RootLease {
    file: File,
    root: PathBuf,
    identity: Identity,
    lock_identity: Identity,
}
impl RootLease {
    pub fn acquire(root: &Path, resetting: bool) -> Result<Arc<Self>, String> {
        Self::acquire_mode(root, resetting, true)
    }
    pub fn acquire_for_salvage(root: &Path) -> Result<Arc<Self>, String> {
        Self::acquire_mode(root, true, false)
    }
    fn acquire_mode(root: &Path, resetting: bool, create: bool) -> Result<Arc<Self>, String> {
        let identity = Identity::read(&directory(root)?)?;
        // Reject aliases using metadata only. Opening/closing a live SQLite
        // inode before acquiring this lease can release POSIX process locks.
        for name in [
            DATABASE,
            crate::layout::DATABASE_WAL,
            crate::layout::DATABASE_SHM,
            crate::layout::DATABASE_JOURNAL,
        ] {
            match crate::fs::symlink_metadata(root.join(name)) {
                Ok(m) if regular(&m, false) && m.dev() == identity.device => {}
                Ok(_) => return Err("DB関連ファイルのリンク・実体を確認できません".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        if create && !exists(&root.join(LOCK_FILE))? {
            match write_new(&root.join(LOCK_FILE), b"") {
                Ok(()) => {}
                Err(e) if exists(&root.join(LOCK_FILE))? => {
                    let _ = e;
                }
                Err(e) => return Err(e),
            }
        }
        let file = open_file(
            &root.join(LOCK_FILE),
            if create { libc::O_RDWR } else { libc::O_RDONLY },
        )?;
        let m = crate::fs::metadata(&file).map_err(|error| error.to_string())?;
        if !regular(&m, true) {
            return Err("保存先の排他ファイルが不正です".into());
        }
        file.try_lock()
            .map_err(|e| format!("他のアプリが保存先を使用中、または排他を取得できません: {e}"))?;
        let lease = Arc::new(Self {
            file,
            root: root.into(),
            identity,
            lock_identity: Identity::read(&m)?,
        });
        lease.verify(root)?;
        if !resetting && exists(&root.join(RESET_PENDING))? {
            return Err("未完了の初期化があります。元の起動設定でアプリを起動してください".into());
        }
        Ok(lease)
    }
    pub fn verify(&self, root: &Path) -> Result<(), String> {
        if root != self.root
            || !self.identity.matches(&directory(root)?)
            || !self
                .lock_identity
                .matches(&crate::fs::metadata(&self.file).map_err(|error| error.to_string())?)
            || !self.lock_identity.matches(&meta(&root.join(LOCK_FILE))?)
        {
            return Err("保存先または排他ファイルの実体が変わっています".into());
        }
        Ok(())
    }
}
impl Drop for RootLease {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
