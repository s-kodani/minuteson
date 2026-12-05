use super::*;
#[cfg(any(test, feature = "test-support"))]
use crate::bootstrap::move_recovery::KeptMove;

#[cfg(any(test, feature = "test-support"))]
const PREFIX: &str = ".relocation-direct-";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Selection {
    pub(super) operation_id: String,
    pub(super) archive_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cleanup_hash: Option<String>,
}

impl Selection {
    pub(super) fn validate(&self, target: &Path) -> Result<(), String> {
        if !uuid(&self.operation_id)
            || target.file_name()
                != Some(std::ffi::OsStr::new(&format!(
                    "MON-meetings-{}",
                    self.operation_id
                )))
            || self.archive_hash.as_deref().is_some_and(|hash| !sha(hash))
            || self.cleanup_hash.as_deref().is_some_and(|hash| !sha(hash))
        {
            return Err("移動後の保存先の記録が不正です".into());
        }
        Ok(())
    }
}

impl Bootstrap {
    pub(super) fn retire_legacy_move(&self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "起動設定ロックを取得できません")?;
        self.guard(&state)?;
        let Some(loaded) = &state.loaded else {
            return Ok(());
        };
        let mut record = loaded.record.clone();
        let pending = record.pending_move.take();
        let cleanup = record
            .direct_move
            .as_mut()
            .and_then(|m| m.cleanup_hash.take());
        if pending.is_none() && cleanup.is_none() {
            return Ok(());
        }
        if record.current.admit().is_err() {
            // 既存の起動診断や救出が、現在のルートの異常を扱う。
            return Ok(());
        }
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or("起動設定の版が上限です")?;
        self.archive_legacy_move(loaded)?;
        self.write(&mut state, record)
    }

    fn archive_legacy_move(&self, loaded: &Loaded) -> Result<(), String> {
        let name = format!(".retired-move-{}.json", loaded.bytes_hash);
        let encoded = std::ffi::CString::new(name.as_str()).unwrap();
        let fd = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                encoded.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                0,
            )
        };
        if fd >= 0 {
            let file = unsafe { File::from_raw_fd(fd) };
            let metadata = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            if !regular(&metadata, true) || metadata.len() != loaded.bytes.len() as u64 {
                return Err("旧保存先変更の保全記録を確認できません".into());
            }
            file.take(LIMIT + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes != loaded.bytes {
                return Err("旧保存先変更の保全記録が起動設定と一致しません".into());
            }
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.to_string());
            }
            let temp = format!(".retired-move-{}.tmp", Uuid::new_v4());
            recovery::write_new(&self.config.join(&temp), &loaded.bytes)?;
            let temp = std::ffi::CString::new(temp).unwrap();
            self.guard_directory()?;
            if unsafe {
                libc::renameatx_np(
                    self.directory.as_raw_fd(),
                    temp.as_ptr(),
                    self.directory.as_raw_fd(),
                    encoded.as_ptr(),
                    libc::RENAME_EXCL,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        crate::native_fs::sync_handle(&self.directory).map_err(|e| e.to_string())
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Journal {
    operation_id: String,
    source: PathBuf,
    target: PathBuf,
}

#[cfg(any(test, feature = "test-support"))]
fn journal_name(operation: &str) -> String {
    format!("{PREFIX}{operation}.json")
}

#[cfg(any(test, feature = "test-support"))]
impl Journal {
    pub(super) fn begin(
        bootstrap: &Bootstrap,
        operation: &str,
        source: &Path,
        target: &Path,
    ) -> Result<Self, String> {
        let journal = Self {
            operation_id: operation.into(),
            source: source.into(),
            target: target.into(),
        };
        journal.validate(operation)?;
        bootstrap.guard_directory()?;
        let bytes = serde_json::to_vec(&journal).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("保存先変更の記録が容量上限を超えています".into());
        }
        let temp_name = format!(".move-intent-{}.tmp", Uuid::new_v4());
        let temporary = std::ffi::CString::new(temp_name.as_str()).unwrap();
        let fd = unsafe {
            libc::openat(
                bootstrap.directory.as_raw_fd(),
                temporary.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(&bytes)
            .and_then(|_| crate::native_fs::sync_handle(&file))
            .map_err(|e| e.to_string())?;
        drop(file);
        let final_name = std::ffi::CString::new(journal_name(operation)).unwrap();
        bootstrap.guard_directory()?;
        if unsafe {
            libc::renameatx_np(
                bootstrap.directory.as_raw_fd(),
                temporary.as_ptr(),
                bootstrap.directory.as_raw_fd(),
                final_name.as_ptr(),
                libc::RENAME_EXCL,
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        crate::native_fs::sync_handle(&bootstrap.directory).map_err(|e| e.to_string())?;
        Ok(journal)
    }

    fn validate(&self, operation: &str) -> Result<(), String> {
        absolute(&self.source)?;
        absolute(&self.target)?;
        if self.operation_id != operation
            || self.source.starts_with(&self.target)
            || self.target.starts_with(&self.source)
        {
            return Err("中断した保存先変更の記録が不正です".into());
        }
        Selection {
            operation_id: operation.into(),
            archive_hash: None,
            cleanup_hash: None,
        }
        .validate(&self.target)
    }

    pub(super) fn finish(&self, bootstrap: &Bootstrap) -> Result<(), String> {
        bootstrap.guard_directory()?;
        let path = bootstrap.config.join(journal_name(&self.operation_id));
        let Some((observed, metadata)) = Self::read(bootstrap, &self.operation_id)? else {
            return Ok(());
        };
        if &observed != self {
            return Err("中断した保存先変更の記録が変わりました".into());
        }
        crate::native_fs::remove_owned(&path, &metadata).map_err(|e| e.to_string())?;
        crate::native_fs::sync_handle(&bootstrap.directory).map_err(|e| e.to_string())
    }

    fn read(bootstrap: &Bootstrap, operation: &str) -> Result<Option<(Self, Metadata)>, String> {
        if !uuid(operation) {
            return Err("中断した保存先変更の操作IDが不正です".into());
        }
        let name = std::ffi::CString::new(journal_name(operation)).unwrap();
        let fd = unsafe {
            libc::openat(
                bootstrap.directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                0,
            )
        };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return if error.kind() == std::io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(error.to_string())
            };
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        let meta = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !regular(&meta, true) || meta.len() > LIMIT {
            return Err("中断した保存先変更の記録の形式・容量が不正です".into());
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("中断した保存先変更の記録が容量上限を超えています".into());
        }
        let journal: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        journal.validate(operation)?;
        Ok(Some((journal, meta)))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Bootstrap {
    pub(super) fn interrupted_direct_moves(
        &self,
        record: &Record,
    ) -> Result<Vec<KeptMove>, String> {
        self.guard_directory()?;
        let mut moves = Vec::new();
        for child in std::fs::read_dir(&self.config).map_err(|e| e.to_string())? {
            let child = child.map_err(|e| e.to_string())?;
            let name = child.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_prefix(PREFIX))
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            let Some((journal, _)) = Journal::read(self, id)? else {
                continue;
            };
            if journal.target == record.current.path {
                // 設定公開の直後に中断された場合は、新しい保存先を保持する。
                if record
                    .direct_move
                    .as_ref()
                    .is_some_and(|selection| selection.operation_id == id)
                {
                    let _ = journal.finish(self);
                }
                continue;
            }
            if crate::native_fs::symlink_metadata(&journal.target)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                // 別ボリュームが外れている間も通知を残す。
                if journal
                    .target
                    .parent()
                    .is_some_and(|parent| directory(parent).is_ok())
                {
                    continue;
                }
            }
            if moves.len() >= 1024 {
                return Err("中断した保存先変更の記録が件数上限を超えています".into());
            }
            moves.push(KeptMove {
                operation_id: journal.operation_id,
                source: journal.source,
                destination: journal.target,
                decision_pending: false,
                interrupted: true,
            });
        }
        moves.sort_by(|a, b| a.operation_id.cmp(&b.operation_id));
        Ok(moves)
    }
}
