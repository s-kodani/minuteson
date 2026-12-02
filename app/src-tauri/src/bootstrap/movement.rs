//! 保存先の確認をファイルの実体と結び付け、検証済みのコピーだけを選択する。
use super::*;
use crate::data_controller::{MovePreview, MoveReceipt};
use crate::storage::backup::relocation::direct::{Destination, Inventory};

pub(crate) enum Prepared {
    New(NewMove),
    Pending(Box<super::move_recovery::Review>),
}
impl Prepared {
    pub(crate) fn preview(&self) -> MovePreview {
        match self {
            Self::New(p) => p.preview(),
            Self::Pending(p) => p.preview(),
        }
    }
    pub(crate) fn refresh(
        &mut self,
        b: &Bootstrap,
        s: &Storage,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<(), String> {
        match self {
            Self::New(p) => p.refresh(b, s, cancelled, progress),
            Self::Pending(p) => {
                *p = Box::new(b.prepare_pending_move(s, cancelled, progress)?);
                Ok(())
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn publish(
        &mut self,
        b: &Bootstrap,
        s: &Storage,
        confirmation: &str,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<MoveReceipt, String> {
        self.publish_with_cleanup(b, s, confirmation, false, cancelled, progress)
    }

    pub(crate) fn publish_with_cleanup(
        &mut self,
        b: &Bootstrap,
        s: &Storage,
        confirmation: &str,
        delete_source: bool,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<MoveReceipt, String> {
        match self {
            Self::New(p) => p.publish(b, s, confirmation, delete_source, cancelled, progress),
            Self::Pending(_) if delete_source => {
                Err("旧方式の未完了移動ではコピー元を削除できません".into())
            }
            Self::Pending(p) => p.resume(b, s, confirmation, cancelled, progress),
        }
    }
    pub(crate) fn keep(
        &mut self,
        b: &Bootstrap,
        s: &Storage,
        confirmation: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<MoveReceipt, String> {
        match self {
            Self::Pending(p) => p.keep(b, s, confirmation, cancelled),
            Self::New(_) => Err("未完了移動の保持確認ではありません".into()),
        }
    }
}
pub(crate) struct NewMove {
    preview: MovePreview,
    parent: PathBuf,
    parent_file: File,
    parent_identity: Identity,
    current: Root,
    revision: u64,
    inventory: Option<Inventory>,
}

fn check(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("保存先変更を取り消しました。旧保存先を保持します".into())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
pub(super) fn capacity(parent: &Path) -> Result<u64, String> {
    crate::windows_files::available(parent)
}
#[cfg(unix)]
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

impl Bootstrap {
    pub(crate) fn prepare_move(
        &self,
        storage: &Storage,
        parent: &Path,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<Prepared, String> {
        check(cancelled)?;
        // Resolve system aliases once, but bind the resolved parent thereafter.
        let parent = parent.canonicalize().map_err(|e| e.to_string())?;
        let metadata = directory(&parent)?;
        local(&parent)?;
        let parent_file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&parent)
            .map_err(|e| e.to_string())?;
        let parent_identity = Identity::read(&metadata)?;
        if !parent_identity
            .matches(&crate::native_fs::metadata(&parent_file).map_err(|e| e.to_string())?)
        {
            return Err("選択した親フォルダーが変更されています".into());
        }
        let operation_id = Uuid::new_v4().to_string();
        let target = parent.join(format!("MON-meetings-{operation_id}"));
        let mut prepared = NewMove {
            preview: MovePreview {
                confirmation_id: String::new(),
                operation_id,
                source: storage.root().into(),
                destination: target,
                meeting_count: 0,
                file_count: None,
                required_bytes: 0,
                available_bytes: 0,
                pending: false,
                resume_allowed: true,
                resume_reason: None,
                copied_paths: None,
                expected_paths: None,
            },
            parent,
            parent_file,
            parent_identity,
            current: Root::metadata(storage.root())?,
            revision: 0,
            inventory: None,
        };
        prepared.refresh(self, storage, cancelled, progress)?;
        Ok(Prepared::New(prepared))
    }
}

#[cfg(windows)]
fn check_parent_writable(path: &Path, identity: &Identity) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ADD_SUBDIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, READ_CONTROL,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_ADD_SUBDIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("移動先にフォルダーを作成できません: {e}"))?;
    if !identity.matches(
        &crate::native_fs::metadata(&file)
            .map_err(|e| format!("移動先の作成権限を確認できません: {e}"))?,
    ) {
        return Err("移動先の親フォルダーの実体が変更されています".into());
    }
    Ok(())
}

#[cfg(unix)]
fn check_parent_writable(parent: &File) -> Result<(), String> {
    if unsafe {
        libc::faccessat(
            parent.as_raw_fd(),
            c".".as_ptr(),
            libc::W_OK | libc::X_OK,
            libc::AT_EACCESS,
        )
    } != 0
    {
        return Err(format!(
            "移動先にフォルダーを作成できません: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

impl NewMove {
    pub(crate) fn preview(&self) -> MovePreview {
        self.preview.clone()
    }

    fn guard(
        &self,
        bootstrap: &Bootstrap,
        storage: &Storage,
        target: &Path,
    ) -> Result<u64, String> {
        let state = bootstrap
            .state
            .lock()
            .map_err(|_| "起動設定ロックを取得できません")?;
        bootstrap.guard(&state)?;
        let record = &state.loaded.as_ref().ok_or("起動設定が未確定です")?.record;
        record.current.verify()?;
        if record.current != self.current
            || storage.root() != self.current.path
            || bootstrap.selected != self.current.path
            || storage.restart_required()
            || bootstrap
                .restart_required
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err("保存先の確認が失効しています。再起動後に確認してください".into());
        }
        if record.pending_move.is_some() {
            return Err("未完了の保存先変更があります。旧保存先と途中コピーを保持します".into());
        }
        if target.starts_with(&self.current.path)
            || self.current.path.starts_with(target)
            || target.starts_with(&bootstrap.config)
            || bootstrap.config.starts_with(target)
            || target.starts_with(&bootstrap.models_root)
            || bootstrap.models_root.starts_with(target)
        {
            return Err("会議・起動設定・モデルの領域と重なる保存先は選べません".into());
        }
        self.guard_parent()?;
        local(&self.parent)?;
        match crate::native_fs::symlink_metadata(target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
            Ok(_) => return Err("確認した新規フォルダー名は既に存在します。上書きしません".into()),
        }
        Ok(record.revision)
    }

    pub(crate) fn refresh(
        &mut self,
        bootstrap: &Bootstrap,
        storage: &Storage,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<(), String> {
        // 中断したコピーを再利用せず、新しい確認と新規フォルダーを使う。
        let (operation_id, destination) = if self.inventory.is_some()
            && crate::native_fs::symlink_metadata(&self.preview.destination).is_ok()
        {
            let id = Uuid::new_v4().to_string();
            let path = self.parent.join(format!("MON-meetings-{id}"));
            (id, path)
        } else {
            (
                self.preview.operation_id.clone(),
                self.preview.destination.clone(),
            )
        };
        let revision = self.guard(bootstrap, storage, &destination)?;
        progress("verifying");
        crate::operation_observation::stage("relocation_preview", None, "files");
        #[cfg(windows)]
        check_parent_writable(&self.parent, &self.parent_identity)?;
        #[cfg(unix)]
        check_parent_writable(&self.parent_file)?;
        let inventory = storage.relocation_inventory(cancelled)?;
        let required = inventory
            .bytes
            .checked_add(64 * 1024 * 1024)
            .filter(|n| *n <= 9_007_199_254_740_991)
            .ok_or("移動容量が範囲外です")?;
        let available = capacity(&self.parent)?;
        check(cancelled)?;
        if self.guard(bootstrap, storage, &destination)? != revision {
            return Err("起動設定が確認中に変更されています".into());
        }
        self.preview.confirmation_id = Uuid::new_v4().to_string();
        self.preview.operation_id = operation_id;
        self.preview.destination = destination;
        self.preview.meeting_count = inventory.meetings;
        self.preview.file_count = Some(inventory.files);
        self.preview.required_bytes = required;
        self.preview.available_bytes = available;
        self.revision = revision;
        self.inventory = Some(inventory);
        Ok(())
    }

    pub(crate) fn publish(
        &mut self,
        bootstrap: &Bootstrap,
        storage: &Storage,
        confirmation: &str,
        delete_source: bool,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<MoveReceipt, String> {
        check(cancelled)?;
        if confirmation != self.preview.confirmation_id
            || self.guard(bootstrap, storage, &self.preview.destination)? != self.revision
        {
            return Err("保存先変更の確認が古くなっています。再確認してください".into());
        }
        if capacity(&self.parent)? < self.preview.required_bytes {
            return Err("移動先の容量が不足しています。容量を確保して再確認してください".into());
        }
        progress("verifying");
        crate::operation_observation::stage("relocation_preview", None, "files");
        let inventory = self.inventory.as_ref().ok_or("移動対象が未確認です")?;
        let mut copy = storage.begin_direct_copy(inventory, cancelled)?;
        if self.guard(bootstrap, storage, &self.preview.destination)? != self.revision {
            return Err("起動設定が確認後に変更されています".into());
        }
        check(cancelled)?;
        let journal = direct_move::Journal::begin(
            bootstrap,
            &self.preview.operation_id,
            &self.current.path,
            &self.preview.destination,
        )?;
        let mut created = None;
        let result = (|| {
            let name = std::ffi::CString::new(
                self.preview
                    .destination
                    .file_name()
                    .ok_or("新規フォルダー名がありません")?
                    .as_bytes(),
            )
            .map_err(|e| e.to_string())?;
            if unsafe { libc::mkdirat(self.parent_file.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            self.guard_parent()?;
            let metadata = directory(&self.preview.destination)?;
            let target = created.insert(Destination::bind(&self.preview.destination, metadata)?);
            let (archive_hash, cleanup_hash) =
                copy.copy(target, delete_source, cancelled, progress)?;
            crate::native_fs::sync_handle(&self.parent_file).map_err(|e| e.to_string())?;
            progress("switching");
            crate::operation_observation::stage("relocation_switching", None, "files");
            let mut state = bootstrap
                .state
                .lock()
                .map_err(|_| "起動設定ロックを取得できません")?;
            bootstrap.guard(&state)?;
            let mut record = state
                .loaded
                .as_ref()
                .ok_or("起動設定が未確定です")?
                .record
                .clone();
            if record.current != self.current
                || record.revision != self.revision
                || record.pending_move.is_some()
            {
                return Err("保存先切替直前に確認が失効しました。再確認してください".into());
            }
            self.current.verify()?;
            self.guard_parent()?;
            target.verify_tree(cancelled)?;
            record.current = Root::inspect(&self.preview.destination)?;
            record.revision = record
                .revision
                .checked_add(1)
                .ok_or("起動設定の版が上限です")?;
            record.origin = Origin::Relocated;
            record.activation = None;
            record.recovery = None;
            record.direct_move = Some(direct_move::Selection {
                operation_id: self.preview.operation_id.clone(),
                archive_hash,
                cleanup_hash,
            });
            record.validate()?;
            copy.retire(delete_source, cancelled)?;
            // 設定公開で失敗しても切替が済んでいる場合がある。両方を保持して再起動で判断する。
            bootstrap
                .restart_required
                .store(true, std::sync::atomic::Ordering::Release);
            bootstrap.write(&mut state, record)?;
            Ok(MoveReceipt {
                operation_id: self.preview.operation_id.clone(),
                source: self.preview.source.clone(),
                destination: self.preview.destination.clone(),
                restart_required: true,
                retained: false,
                delete_source,
            })
        })();
        if result.is_ok() {
            let _ = journal.finish(bootstrap);
        } else if !storage.restart_required() {
            let removed = match created {
                Some(target) => self.guard_parent().and_then(|_| target.discard()).is_ok(),
                None => crate::native_fs::symlink_metadata(&self.preview.destination)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
            };
            if removed {
                let _ = journal.finish(bootstrap);
            }
        }
        result
    }

    fn guard_parent(&self) -> Result<(), String> {
        if !self.parent_identity.matches(&directory(&self.parent)?)
            || !self
                .parent_identity
                .matches(&crate::native_fs::metadata(&self.parent_file).map_err(|e| e.to_string())?)
        {
            return Err("確認した親フォルダーの実体が変更されています".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
