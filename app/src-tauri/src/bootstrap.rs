//! macOS meeting-root selection precedes opening SQLite. No silent fallback,
//! copy, deletion, or activation of an unverified relocation destination.
use crate::native_fs::Metadata;
use crate::storage::Storage;
#[cfg(windows)]
use mon_native::windows_io;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;
#[cfg(windows)]
use windows_io as libc;
#[cfg(windows)]
use windows_io::{AsRawFd, FromRawFd, OsStrExt};
#[cfg(unix)]
type Descriptor = std::os::fd::RawFd;
#[cfg(windows)]
type Descriptor = windows_io::RawFd;

const NAME: &str = "bootstrap.json";
const LOCK: &str = ".bootstrap.lock";
const STAMP: &[u8] = b"MON bootstrap 1\n";
const LIMIT: u64 = 32 * 1024;

mod direct_move;
pub(crate) mod move_recovery;
pub(crate) mod movement;
#[allow(dead_code)] // Native coordinator/UI and cutover integration follow.
pub(crate) mod placement;
pub(crate) mod recovery;
pub(crate) mod reset;
pub(crate) mod salvage;

#[derive(Debug)]
pub(crate) enum StartupStorageError {
    Configuration(String),
    MeetingDatabase(String),
    PendingSalvage,
    Other(String),
}

impl StartupStorageError {
    pub(crate) fn salvage_available(&self) -> bool {
        matches!(self, Self::Configuration(_) | Self::MeetingDatabase(_))
    }

    fn from_database(error: Box<dyn std::error::Error>) -> Self {
        if Storage::is_salvage_blocker(error.as_ref()) {
            Self::MeetingDatabase(error.to_string())
        } else {
            Self::Other(error.to_string())
        }
    }

    fn without_salvage(self) -> Self {
        Self::Other(self.into())
    }
}

impl From<String> for StartupStorageError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for StartupStorageError {
    fn from(error: &str) -> Self {
        Self::Other(error.into())
    }
}

impl From<StartupStorageError> for String {
    fn from(error: StartupStorageError) -> Self {
        match error {
            StartupStorageError::Configuration(message)
            | StartupStorageError::MeetingDatabase(message)
            | StartupStorageError::Other(message) => message,
            StartupStorageError::PendingSalvage => "データ復元モードです。".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Identity {
    device: u64,
    inode: u64,
    birth_ns: u64,
}
impl Identity {
    fn read(m: &Metadata) -> Result<Self, String> {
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
    fn matches(&self, m: &Metadata) -> bool {
        Self::read(m).is_ok_and(|i| i == *self)
    }
    fn tuple(&self) -> (u64, u64, u64) {
        (self.device, self.inode, self.birth_ns)
    }
    fn same_persistent(&self, current: &Self) -> bool {
        mon_native::identity::matches_persistent_identity(
            self.tuple(),
            current.tuple(),
            cfg!(target_os = "macos"),
        )
    }
    /// 保存済み証拠を照合し、操作中の厳密な再確認に使う現在値を返す。
    fn admit(&self, metadata: &Metadata, changed: &str) -> Result<Self, String> {
        let current = Self::read(metadata)?;
        if !self.same_persistent(&current) {
            return Err(changed.into());
        }
        Ok(current)
    }
}
fn absolute(path: &Path) -> Result<(), String> {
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
fn directory(path: &Path) -> Result<Metadata, String> {
    absolute(path)?;
    let m = crate::native_fs::symlink_metadata(path)
        .map_err(|e| format!("保存先を確認できません。空の保存先へ切り替えません: {e}"))?;
    if !m.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != path {
        return Err("保存先の実体または親が変更されています。データを保持します".into());
    }
    Ok(m)
}
fn regular(m: &Metadata, private: bool) -> bool {
    m.is_file() && m.nlink() == 1 && (!private || m.mode() & 0o077 == 0)
}
fn hash(bytes: &[u8]) -> String {
    mon_core::hash::sha256_hex(bytes)
}
fn uuid(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|u| u.to_string() == s)
}
fn sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Only local writable filesystems are candidates. This is not a throughput
/// qualification or proof of power-loss behavior. Network roots are rejected.
#[cfg(windows)]
fn local(path: &Path) -> Result<(), String> {
    crate::windows_files::local_ntfs(path)
}
#[cfg(unix)]
fn local(path: &Path) -> Result<(), String> {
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
fn mount_supported(flags: u32, kind: &[u8]) -> bool {
    flags & libc::MNT_LOCAL as u32 != 0 && flags & libc::MNT_RDONLY as u32 == 0 && kind == b"apfs"
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Root {
    path: PathBuf,
    directory: Identity,
    database: Identity,
}
impl Root {
    fn same_persistent(&self, current: &Self) -> bool {
        self.path == current.path
            && self.directory.same_persistent(&current.directory)
            && self.database.same_persistent(&current.database)
    }

    fn admit(&self) -> Result<Self, String> {
        let current = Self::metadata(&self.path)?;
        if !self.same_persistent(&current) {
            return Err("登録したフォルダーまたは会議データのファイルが現在のものと一致しません。保存先を確認してください。".into());
        }
        Ok(current)
    }

    fn metadata(path: &Path) -> Result<Self, String> {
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

    fn identity_metadata(path: &Path) -> Result<(Self, u64), String> {
        let d = directory(path)?;
        local(path)?;
        let m = crate::native_fs::symlink_metadata(path.join("meetings.sqlite3"))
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
    fn inspect(path: &Path) -> Result<Self, String> {
        Self::inspect_for_startup(path).map_err(Into::into)
    }

    fn inspect_for_startup(path: &Path) -> Result<Self, StartupStorageError> {
        let root = Self::startup_metadata(path)?;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path.join("meetings.sqlite3"))
            .map_err(|e| e.to_string())?;
        if !root
            .database
            .matches(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)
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
    fn bound(storage: &Storage) -> Result<Self, String> {
        storage.verify_bootstrap_database()?;
        let root = Self::metadata(storage.root())?;
        storage.verify_bootstrap_database()?;
        Ok(root)
    }
    fn verify(&self) -> Result<(), String> {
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
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Origin {
    Default,
    Relocated,
    Recovered,
    Salvaged,
}

/// Durable intent only. Startup always opens `current`, never this target.
/// Copy verification and destination activation are supplied by relocation,
/// not by a user-editable path or a claim of progress in this record.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PendingMove {
    operation_id: String,
    confirmation_id: String,
    source: Root,
    target: PathBuf,
    target_directory: Identity,
    manifest_hash: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Activation {
    pending: PendingMove,
    control_hash: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Record {
    revision: u64,
    origin: Origin,
    current: Root,
    pending_move: Option<PendingMove>,
    // An inactive selection has no relocation admission capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    activation: Option<Activation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_move: Option<direct_move::Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<recovery::Recovery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    salvage: Option<salvage::SelectionRecord>,
}
impl Record {
    fn pending_startup_review(&self) -> bool {
        self.pending_move.is_some()
            || self
                .recovery
                .as_ref()
                .is_some_and(recovery::Recovery::needs_review)
    }

    fn validate(&self) -> Result<(), String> {
        absolute(&self.current.path)?;
        let has_selection = self.activation.is_some() || self.direct_move.is_some();
        if (self.origin == Origin::Relocated) != has_selection
            || (self.activation.is_some() && self.direct_move.is_some())
        {
            return Err("保存先切替の所有確認が不正です。自動初期化しません".into());
        }
        if let Some(selection) = &self.direct_move {
            selection.validate(&self.current.path)?;
        }
        if let Some(selection) = &self.salvage {
            selection.validate(&self.current.path)?;
        } else if self.origin == Origin::Salvaged {
            return Err("復元先の登録情報がありません".into());
        }
        if let Some(recovery) = &self.recovery {
            recovery.validate()?;
        }
        if (self.origin == Origin::Recovered && self.recovery.is_none())
            || (self.origin == Origin::Default && self.recovery.is_some())
        {
            return Err("起動設定の復旧記録が一致しません".into());
        }
        if self.revision > i64::MAX as u64 {
            return Err("起動設定の版が範囲外です".into());
        }
        if let Some(p) = &self.pending_move {
            absolute(&p.target)?;
            if !uuid(&p.operation_id)
                || !uuid(&p.confirmation_id)
                || !sha(&p.manifest_hash)
                || !p.source.same_persistent(&self.current)
                || p.target.starts_with(&self.current.path)
                || self.current.path.starts_with(&p.target)
            {
                return Err("移動の起動設定が不正です。旧保存先を変更しません".into());
            }
        }
        if let Some(a) = &self.activation {
            let p = &a.pending;
            absolute(&p.source.path)?;
            absolute(&p.target)?;
            if self.origin != Origin::Relocated
                || !uuid(&p.operation_id)
                || !uuid(&p.confirmation_id)
                || !sha(&p.manifest_hash)
                || !sha(&a.control_hash)
                || p.target != self.current.path
                || !p.target_directory.same_persistent(&self.current.directory)
                || p.target.starts_with(&p.source.path)
                || p.source.path.starts_with(&p.target)
                || self
                    .pending_move
                    .as_ref()
                    .is_some_and(|next| next.operation_id == p.operation_id)
            {
                return Err("保存先切替の所有確認が不正です。自動初期化しません".into());
            }
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Document {
    schema_version: u32,
    record: Record,
    sha256: String,
}
struct Loaded {
    record: Record,
    identity: Identity,
    bytes_hash: String,
    bytes: Vec<u8>,
}
struct State {
    loaded: Option<Loaded>,
    uncertain: bool,
}

// An unrelated concurrent spawn can retain a duplicate of the open file
// description until exec, even with O_CLOEXEC. Closing our descriptor alone
// would then leave the bootstrap flock held past this owner's lifetime.
// Construct the guard only AFTER acquisition; a denied opener must never
// unlock the existing owner's lock.
struct BootstrapLock(File);
impl crate::native_fs::MetadataSource for BootstrapLock {
    fn native_metadata(&self) -> std::io::Result<Metadata> {
        crate::native_fs::metadata(&self.0)
    }
}
impl std::ops::Deref for BootstrapLock {
    type Target = File;
    fn deref(&self) -> &File {
        &self.0
    }
}
impl std::ops::DerefMut for BootstrapLock {
    fn deref_mut(&mut self) -> &mut File {
        &mut self.0
    }
}
impl Drop for BootstrapLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    pub meeting_root: PathBuf,
    pub active_meeting_root: PathBuf,
    pub restart_required: bool,
    pub models_root: PathBuf,
    pub bootstrap_path: PathBuf,
    pub revision: u64,
    pub origin: String,
    pub recovery: Option<recovery::RecoveryView>,
    pub salvage_available: bool,
    pub pending_operation_id: Option<String>,
    pub pending_target: Option<PathBuf>,
    pub kept_moves: Vec<move_recovery::KeptMove>,
}
pub(crate) struct Bootstrap {
    directory: File,
    config: PathBuf,
    identity: Identity,
    lock_identity: Identity,
    selected: PathBuf,
    selected_identity: Identity,
    initial_origin: Origin,
    models_root: PathBuf,
    restored_models: Option<salvage::ModelBinding>,
    invalid_salvage_journal: Option<(String, Option<salvage::Observed>)>,
    state: Mutex<State>,
    restart_required: std::sync::atomic::AtomicBool,
    recovered_this_launch: std::sync::atomic::AtomicBool,
    // Release only after the owner's other fields have been dropped.
    lock: BootstrapLock,
}

impl Bootstrap {
    pub(crate) fn open(config: &Path, app_data: &Path) -> Result<Self, String> {
        Self::open_mode(config, app_data, false, false).map_err(Into::into)
    }
    pub(crate) fn open_for_startup(
        config: &Path,
        app_data: &Path,
    ) -> Result<Self, StartupStorageError> {
        Self::open_mode(config, app_data, false, true)
    }
    fn open_for_reset(config: &Path, app_data: &Path) -> Result<Self, String> {
        Self::open_mode(config, app_data, true, false).map_err(Into::into)
    }
    fn open_mode(
        config: &Path,
        app_data: &Path,
        resetting: bool,
        resume_salvage: bool,
    ) -> Result<Self, StartupStorageError> {
        let (mut result, stamp) = Self::lock_configuration(config, app_data)?;
        if resume_salvage {
            let journal_before = salvage::journal_observation(&result).ok();
            match salvage::startup_intent(&result) {
                Ok(true) => return Err(StartupStorageError::PendingSalvage),
                Ok(false) => {}
                Err(error) => {
                    crate::internal_logs::report_error("salvage", &error);
                    let observation = journal_before.filter(|before| {
                        salvage::journal_observation(&result).as_ref() == Ok(before)
                    });
                    result.invalid_salvage_journal = Some((error, observation));
                }
            }
        }
        let mut loaded = result
            .read_for_startup()
            .map_err(|error| result.with_salvage_issue(error))?;
        if loaded.is_none() && result.invalid_salvage_journal.is_some() {
            return Err(result.with_salvage_issue("登録済みの会議保存先を確認できません".into()));
        }
        if loaded.is_some() != (stamp == STAMP) {
            return Err(
                result.with_salvage_issue(StartupStorageError::Configuration(
                    "起動設定と初期化記録が一致しません。既定の空DBへ切り替えません".into(),
                )),
            );
        }
        result
            .state
            .get_mut()
            .map_err(|_| "起動設定ロックを取得できません")?
            .loaded = loaded.take();
        if !resetting {
            result
                .recover_selection()
                .map_err(|error| result.with_salvage_issue(error))?;
        }
        loaded = result
            .state
            .get_mut()
            .map_err(|_| "起動設定ロックを取得できません")?
            .loaded
            .take();
        let (selected, origin) = match &loaded {
            Some(l) => {
                if resetting {
                    if !l
                        .record
                        .current
                        .directory
                        .matches(&directory(&l.record.current.path)?)
                    {
                        return Err("登録した会議データの保存先が変更されています。保存先を確認してください。".into());
                    }
                } else {
                    l.record.current.verify()?;
                }
                (l.record.current.path.clone(), l.record.origin.clone())
            }
            None => {
                #[cfg(windows)]
                {
                    (app_data.to_path_buf(), Origin::Default)
                }
                #[cfg(not(windows))]
                {
                    // An unregistered top-level database is outside the current
                    // meeting root. Refuse startup and reset without changing it.
                    match crate::native_fs::symlink_metadata(app_data.join("meetings.sqlite3")) {
                        Ok(_) => return Err("現在の会議保存先とは別の場所に会議DBがあります。元のデータを保持しています。保存先を確認してください".into()),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.to_string().into()),
                    }
                    (app_data.join("data"), Origin::Default)
                }
            }
        };
        if crate::native_fs::symlink_metadata(&selected).is_ok_and(|m| !m.is_dir()) {
            return Err("会議保存先が通常のフォルダーではありません".into());
        }
        // Only the native default path may be created before initialization.
        // Configured roots were already verified, so a missing one never reaches here.
        if resetting {
            directory(&selected)?;
        } else {
            crate::native_fs::private_directories(&selected, true)?;
        }
        let selected = selected.canonicalize().map_err(|e| e.to_string())?;
        local(&selected)?;
        if let Ok(m) = crate::native_fs::symlink_metadata(selected.join("meetings.sqlite3")) {
            if !regular(&m, false) {
                return Err("会議DBのリンク・別実体を採用しません".into());
            }
            if !resetting {
                Self::inspect_startup_root(&selected, loaded.as_ref())
                    .map_err(|error| result.with_salvage_issue(error))?;
            }
        }
        result.selected_identity = Identity::read(&directory(&selected)?)?;
        if let Some(selection) = loaded.as_ref().and_then(|l| l.record.salvage.as_ref()) {
            result.models_root = selection.models_root().to_owned();
            result.restored_models = Some(selection.admit_models());
        }
        result.selected = selected;
        result.initial_origin = origin;
        result
            .state
            .get_mut()
            .map_err(|_| "起動設定ロックを取得できません")?
            .loaded = loaded;
        // Before Storage::open can recover or write the selected root.
        if !resetting {
            result.admit_activation()?;
        }
        Ok(result)
    }

    pub(crate) fn with_salvage_issue(&self, error: StartupStorageError) -> StartupStorageError {
        match &self.invalid_salvage_journal {
            Some((journal_error, _)) => StartupStorageError::Other(format!(
                "{}。復元操作の記録を確認できません。記録を保持しています: {journal_error}",
                String::from(error),
            )),
            None => error,
        }
    }

    pub(crate) fn retain_invalid_salvage_journal(&self) {
        if let Some((_, Some(observed))) = &self.invalid_salvage_journal {
            if let Err(error) = salvage::retain_invalid_journal(self, observed) {
                crate::internal_logs::report_error("salvage", &error);
            }
        }
    }

    fn inspect_startup_root(
        path: &Path,
        loaded: Option<&Loaded>,
    ) -> Result<Root, StartupStorageError> {
        Root::inspect_for_startup(path).map_err(|error| {
            if !error.salvage_available() {
                return error;
            }
            // Before SQLite admission, another process or unfinished move may
            // still own the selected root. A bad header alone cannot attest to
            // a stable source in either case.
            if loaded.is_some_and(|loaded| loaded.record.pending_startup_review()) {
                return error.without_salvage();
            }
            let verified = (|| -> Result<StartupStorageError, String> {
                let (candidate, _) = Root::identity_metadata(path)?;
                if loaded.is_some_and(|loaded| !loaded.record.current.same_persistent(&candidate)) {
                    return Err("登録したフォルダーまたは会議データのファイルが現在のものと一致しません。保存先を確認してください。".into());
                }
                let lease = reset::RootLease::acquire_for_salvage(path)
                    .map_err(|e| format!("{}。{e}", String::from(error)))?;
                lease.verify(path)?;
                let verified = match Root::inspect_for_startup(path) {
                    Err(error) => error,
                    Ok(_) => return Err("確認中に会議データのファイルが変更されました。アプリを起動し直してください。".into()),
                };
                if Root::identity_metadata(path)?.0 != candidate {
                    return Err("確認中に会議データのファイルが差し替わりました。保存先を確認してください。".into());
                }
                lease.verify(path)?;
                Ok(verified)
            })();
            verified.unwrap_or_else(StartupStorageError::Other)
        })
    }
    fn lock_configuration(config: &Path, app_data: &Path) -> Result<(Self, Vec<u8>), String> {
        absolute(config)?;
        absolute(app_data)?;
        if let Ok(m) = crate::native_fs::symlink_metadata(config) {
            if !m.is_dir() {
                return Err("起動設定の親が通常のフォルダーではありません".into());
            }
        }
        crate::native_fs::private_directories(config, true)?;
        let config = config.canonicalize().map_err(|e| e.to_string())?;
        let identity = Identity::read(&directory(&config)?)?;
        local(&config)?;
        let c = std::ffi::CString::new(config.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let dir = unsafe { File::from_raw_fd(fd) };
        let lock_name = std::ffi::CString::new(LOCK).unwrap();
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                lock_name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err("起動設定のロックを開けません。設定を保持します".into());
        }
        let lock = unsafe { File::from_raw_fd(fd) };
        if !regular(
            &crate::native_fs::metadata(&lock).map_err(|e| e.to_string())?,
            true,
        ) {
            return Err("起動設定のロックの実体・権限が不正です".into());
        }
        lock.try_lock().map_err(|e| {
            format!("同じ起動設定のアプリが実行中、または排他を確認できません: {e}")
        })?;
        let mut lock = BootstrapLock(lock);
        let lock_identity =
            Identity::read(&crate::native_fs::metadata(&lock).map_err(|e| e.to_string())?)?;
        let mut stamp = vec![];
        (&mut *lock)
            .take(128)
            .read_to_end(&mut stamp)
            .map_err(|e| e.to_string())?;
        if !stamp.is_empty() && stamp != STAMP {
            return Err("起動設定の初期化記録が不正です".into());
        }
        let result = Self {
            directory: dir,
            config,
            identity,
            lock,
            lock_identity,
            selected: PathBuf::new(),
            selected_identity: Identity {
                device: 0,
                inode: 0,
                birth_ns: 0,
            },
            initial_origin: Origin::Default,
            models_root: app_data.join("models"),
            restored_models: None,
            invalid_salvage_journal: None,
            state: Mutex::new(State {
                loaded: None,
                uncertain: false,
            }),
            restart_required: std::sync::atomic::AtomicBool::new(false),
            recovered_this_launch: std::sync::atomic::AtomicBool::new(false),
        };
        result.guard_directory()?;
        Ok((result, stamp))
    }
    pub(crate) fn root(&self) -> &Path {
        &self.selected
    }
    fn guard_directory(&self) -> Result<(), String> {
        if !self.identity.matches(&directory(&self.config)?)
            || !self
                .identity
                .matches(&crate::native_fs::metadata(&self.directory).map_err(|e| e.to_string())?)
            || !self.lock_identity.matches(
                &crate::native_fs::symlink_metadata(self.config.join(LOCK))
                    .map_err(|e| e.to_string())?,
            )
            || !regular(
                &crate::native_fs::metadata(&self.lock).map_err(|e| e.to_string())?,
                true,
            )
        {
            return Err("起動設定の親またはロックが差し替えられています。書き込みません".into());
        }
        Ok(())
    }
    fn read(&self) -> Result<Option<Loaded>, String> {
        self.read_for_startup().map_err(Into::into)
    }
    fn read_for_startup(&self) -> Result<Option<Loaded>, StartupStorageError> {
        self.guard_directory()?;
        let c = std::ffi::CString::new(NAME).unwrap();
        let fd = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0,
            )
        };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            return if e.kind() == std::io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(format!("起動設定を読めません。保存先を変更しません: {e}").into())
            };
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        let metadata = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !regular(&metadata, true) || metadata.len() > LIMIT {
            return Err("起動設定の形式・権限・容量が不正です".into());
        }
        let identity = Identity::read(&metadata)?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("起動設定が読込中に容量上限を超えました".into());
        }
        // Only classify the document after rechecking the file and its owner.
        let current = crate::native_fs::symlink_metadata(self.config.join(NAME))
            .map_err(|e| e.to_string())?;
        if !identity.matches(&current)
            || current.len() != metadata.len()
            || current.mtime() != metadata.mtime()
            || current.mtime_nsec() != metadata.mtime_nsec()
            || current.ctime() != metadata.ctime()
            || current.ctime_nsec() != metadata.ctime_nsec()
        {
            return Err("起動設定が読込中に差し替えられています".into());
        }
        self.guard_directory()?;
        let doc: Document = serde_json::from_slice(&bytes).map_err(|e| {
            StartupStorageError::Configuration(format!(
                "起動設定が不正です。空DBへ切り替えません: {e}"
            ))
        })?;
        if doc.schema_version != 3
            || !sha(&doc.sha256)
            || hash(&serde_json::to_vec(&doc.record).map_err(|e| e.to_string())?) != doc.sha256
        {
            return Err(StartupStorageError::Configuration(
                "起動設定の形式版またはSHAが一致しません".into(),
            ));
        }
        doc.record.validate()?;
        Ok(Some(Loaded {
            record: doc.record,
            identity,
            bytes_hash: hash(&bytes),
            bytes,
        }))
    }
    fn guard(&self, state: &State) -> Result<(), String> {
        if state.uncertain {
            return Err(
                "起動設定の永続化が未確定です。操作を停止し再起動後に確認してください".into(),
            );
        }
        let now = self.read()?;
        match (&state.loaded, now) {
            (None, None) => Ok(()),
            (Some(old), Some(now))
                if old.identity == now.identity
                    && old.bytes_hash == now.bytes_hash
                    && old.record == now.record =>
            {
                Ok(())
            }
            _ => Err("起動設定が変更されています。古い確認では更新しません".into()),
        }
    }
    fn write(&self, state: &mut State, record: Record) -> Result<(), String> {
        self.guard(state)?;
        record.validate()?;
        let digest = hash(&serde_json::to_vec(&record).map_err(|e| e.to_string())?);
        let bytes = serde_json::to_vec(&Document {
            schema_version: 3,
            record,
            sha256: digest,
        })
        .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("起動設定が容量上限を超えています".into());
        }
        let name = std::ffi::CString::new(format!(".bootstrap-{}.tmp", Uuid::new_v4())).unwrap();
        let fd = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                name.as_ptr(),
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
        self.guard(state)?;
        let target = std::ffi::CString::new(NAME).unwrap();
        // First creation cannot replace another file that appeared after guard.
        let flags = if state.loaded.is_none() {
            libc::RENAME_EXCL
        } else {
            0
        };
        if unsafe {
            libc::renameatx_np(
                self.directory.as_raw_fd(),
                name.as_ptr(),
                self.directory.as_raw_fd(),
                target.as_ptr(),
                flags,
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // Rename may already have committed. Never retry against stale state
        // after a sync/read failure; next launch reads the durable selection.
        state.uncertain = true;
        placement::activation::publication_checkpoint()?;
        crate::native_fs::sync_handle(&self.directory).map_err(|e| e.to_string())?;
        state.loaded = self.read()?;
        if state
            .loaded
            .as_ref()
            .is_none_or(|l| l.bytes_hash != hash(&bytes))
        {
            return Err("起動設定の確定結果が一致しません".into());
        }
        state.uncertain = false;
        Ok(())
    }
    pub(crate) fn initialize(&self, storage: &Storage) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "起動設定ロックを取得できません")?;
        self.guard(&state)?;
        if storage.root() != self.selected
            || !self.selected_identity.matches(&directory(&self.selected)?)
        {
            return Err("開いた会議保存先が起動設定と一致しません".into());
        }
        if let Some(l) = &state.loaded {
            if l.record.current.path != storage.root() {
                return Err("旧Storageは終了待ちです。保存先切替後に再起動してください".into());
            }
            if l.record.current != Root::bound(storage)? {
                return Err("開いた会議DBの実体が起動設定と一致しません".into());
            }
            return Ok(());
        }
        let root = Root::bound(storage)?;
        // Stamp BEFORE publication, so an initialization crash or deletion of
        // bootstrap.json can never trigger automatic empty-root fallback.
        let mut lock = self.lock.try_clone().map_err(|e| e.to_string())?;
        lock.seek(SeekFrom::Start(0))
            .and_then(|_| lock.write_all(STAMP))
            .and_then(|_| crate::native_fs::sync_handle(&lock))
            .map_err(|e| e.to_string())?;
        self.write(
            &mut state,
            Record {
                revision: 0,
                origin: self.initial_origin.clone(),
                current: root,
                pending_move: None,
                activation: None,
                direct_move: None,
                recovery: None,
                salvage: None,
            },
        )
    }
    pub(crate) fn view(&self) -> Result<View, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "起動設定ロックを取得できません")?;
        self.guard(&state)?;
        let r = &state.loaded.as_ref().ok_or("起動設定が未確定です")?.record;
        r.current.verify()?;
        Ok(View {
            meeting_root: r.current.path.clone(),
            active_meeting_root: self.selected.clone(),
            restart_required: self
                .restart_required
                .load(std::sync::atomic::Ordering::Acquire)
                || self.selected != r.current.path,
            models_root: self.models_root.clone(),
            bootstrap_path: self.config.join(NAME),
            revision: r.revision,
            origin: match r.origin {
                Origin::Default => "default",
                Origin::Relocated => "relocated",
                Origin::Recovered => "recovered",
                Origin::Salvaged => "salvaged",
            }
            .into(),
            recovery: r.recovery.as_ref().map(|r| r.view(&self.config)),
            salvage_available: r.salvage.is_some(),
            pending_operation_id: r.pending_move.as_ref().map(|p| p.operation_id.clone()),
            pending_target: r.pending_move.as_ref().map(|p| p.target.clone()),
            kept_moves: self.kept_moves(r)?,
        })
    }
    // Internal intent lifecycle for relocation. No command accepts these paths;
    // only a later verified-copy capability may activate a new current root.
    #[allow(dead_code)]
    pub(crate) fn begin_move(
        &self,
        operation: &str,
        confirmation: &str,
        target: &Path,
        manifest: &str,
        expected_revision: u64,
    ) -> Result<View, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "起動設定ロックを取得できません")?;
        self.guard(&state)?;
        let mut r = state
            .loaded
            .as_ref()
            .ok_or("起動設定が未確定です")?
            .record
            .clone();
        r.current.verify()?;
        if self
            .restart_required
            .load(std::sync::atomic::Ordering::Acquire)
            || self.selected != r.current.path
        {
            return Err("旧Storageは終了待ちです。次の移動は再起動後に確認してください".into());
        }
        if let Some(p) = &r.pending_move {
            if p.operation_id == operation
                && p.confirmation_id == confirmation
                && p.target == target
                && p.manifest_hash == manifest
            {
                drop(state);
                return self.view();
            }
            return Err("別の保存先移動が未完了です。旧保存先を維持します".into());
        }
        if r.revision != expected_revision {
            return Err("起動設定の確認が古くなっています".into());
        }
        if target.starts_with(&self.config)
            || self.config.starts_with(target)
            || target.starts_with(&self.models_root)
            || self.models_root.starts_with(target)
        {
            return Err("起動設定またはモデルの領域を会議保存先にできません".into());
        }
        local(target)?;
        let metadata = directory(target)?;
        if metadata.mode() & 0o077 != 0
            || std::fs::read_dir(target)
                .map_err(|e| e.to_string())?
                .next()
                .is_some()
        {
            return Err(
                "移動先は新しい非公開の空フォルダーに限定します。既存物を採用しません".into(),
            );
        }
        let p = PendingMove {
            operation_id: operation.into(),
            confirmation_id: confirmation.into(),
            source: r.current.clone(),
            target: target.into(),
            target_directory: Identity::read(&metadata)?,
            manifest_hash: manifest.into(),
        };
        r.pending_move = Some(p);
        r.revision = r.revision.checked_add(1).ok_or("起動設定の版が上限です")?;
        self.write(&mut state, r)?;
        drop(state);
        self.view()
    }
    #[allow(dead_code)]
    pub(crate) fn cancel_move(&self, operation: &str) -> Result<View, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "起動設定ロックを取得できません")?;
        self.guard(&state)?;
        let mut r = state
            .loaded
            .as_ref()
            .ok_or("起動設定が未確定です")?
            .record
            .clone();
        r.current.verify()?;
        if r.pending_move
            .as_ref()
            .is_none_or(|p| p.operation_id != operation)
        {
            return Err("取消対象の保存先移動が一致しません".into());
        }
        match crate::native_fs::symlink_metadata(
            self.config.join(format!(".relocation-{operation}.sqlite3")),
        ) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
            Ok(_) => {
                return Err(
                    "配置台帳がある移動は、途中コピーの保持・解決を確認するまで記録を消せません"
                        .into(),
                );
            }
        }
        r.pending_move = None;
        r.revision = r.revision.checked_add(1).ok_or("起動設定の版が上限です")?;
        self.write(&mut state, r)?;
        drop(state);
        self.view()
    }
}

#[cfg(test)]
pub(crate) fn set_test_root(config: &Path, data: &Path, root: &Path) {
    let b = Bootstrap::open(config, data).unwrap();
    // A fresh bootstrap has no durable record until current storage is opened
    // and initialized. This is fixture setup, not adoption of an old database.
    let initial = Storage::open(b.root().to_path_buf()).unwrap();
    b.initialize(&initial).unwrap();
    drop(initial);
    let mut state = b.state.lock().unwrap();
    let mut record = state.loaded.as_ref().unwrap().record.clone();
    record.current = Root::inspect(root).unwrap();
    b.write(&mut state, record).unwrap();
}

#[cfg(all(test, unix))]
mod tests;
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    #[test]
    fn windows_parity_legacy_pending_copy_can_be_reviewed_and_kept_after_restart() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let app_data = root.join("data");
        let config = root.join("config");
        let target = root.join("target");
        crate::native_fs::private_directories(&target, false).unwrap();
        let bootstrap = Bootstrap::open(&config, &app_data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        let meeting = storage.create_meeting("旧方式の移動").unwrap();
        let operation = Uuid::new_v4().to_string();
        {
            let snapshot = storage.prepare_relocation_snapshot(&|| false).unwrap();
            bootstrap
                .begin_move(
                    &operation,
                    &Uuid::new_v4().to_string(),
                    &target,
                    snapshot.manifest_hash(),
                    0,
                )
                .unwrap();
            let mut placement = bootstrap.pending_placement(&operation, &snapshot).unwrap();
            assert!(placement
                .copy(&snapshot, &|| target.join("meetings.sqlite3").exists())
                .is_err());
        }
        let original_copy = std::fs::read(target.join("meetings.sqlite3")).unwrap();
        drop(storage);
        drop(bootstrap);

        let bootstrap = Bootstrap::open(&config, &app_data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
        assert_eq!(
            bootstrap.view().unwrap().pending_operation_id.as_deref(),
            Some(operation.as_str())
        );
        let mut pending = bootstrap
            .prepare_pending_move(&storage, &|| false, &|_| {})
            .unwrap();
        let review = pending.preview();
        assert!(review.pending);
        let kept = pending
            .keep(&bootstrap, &storage, &review.confirmation_id, &|| false)
            .unwrap();
        assert!(kept.retained);
        assert_eq!(
            std::fs::read(target.join("meetings.sqlite3")).unwrap(),
            original_copy
        );
        assert_eq!(bootstrap.view().unwrap().meeting_root, storage.root());
        storage.create_meeting("旧保存先で編集").unwrap();
    }
    #[test]
    fn windows_parity_bootstrap_keeps_the_existing_windows_database() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let app_data = root.join("app-data");
        let storage = Storage::open(app_data.clone()).unwrap();
        let meeting = storage.create_meeting("移行前からある会議").unwrap();
        let before =
            crate::windows_files::Identity::at(&app_data.join("meetings.sqlite3")).unwrap();
        drop(storage);
        let selection = Bootstrap::open(&app_data, &app_data).unwrap();
        assert_eq!(selection.root(), app_data.canonicalize().unwrap());
        let storage = selection.open_storage().unwrap();
        assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
        assert_eq!(
            before,
            crate::windows_files::Identity::at(&app_data.join("meetings.sqlite3")).unwrap()
        );
        drop(storage);
        drop(selection);
        let selection = Bootstrap::open(&app_data, &app_data).unwrap();
        let storage = selection.open_storage().unwrap();
        assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
    }
    #[test]
    fn windows_parity_move_copies_verifies_switches_and_reopens_without_deleting_source() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let app_data = root.join("app-data");
        let config = root.join("config");
        let parent = root.join("移動先");
        std::fs::create_dir(&parent).unwrap();
        let selection = Bootstrap::open(&config, &app_data).unwrap();
        let storage = selection.open_storage().unwrap();
        let meeting = storage.create_meeting("保存先を変更する会議").unwrap();
        let mut move_ = selection
            .prepare_move(&storage, &parent, &|| false, &|_| {})
            .unwrap();
        let preview = move_.preview();
        let receipt = move_
            .publish(
                &selection,
                &storage,
                &preview.confirmation_id,
                &|| false,
                &|_| {},
            )
            .unwrap();
        assert!(receipt.restart_required);
        assert!(app_data.join("meetings.sqlite3").is_file());
        drop(storage);
        drop(selection);
        let selection = Bootstrap::open(&config, &app_data).unwrap();
        assert_eq!(selection.root(), preview.destination);
        let storage = selection.open_storage().unwrap();
        assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
        assert!(app_data.join("meetings.sqlite3").is_file());
    }

    #[test]
    fn windows_parity_move_resumes_owned_copy_after_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let config = root.join("config");
        let data = root.join("data");
        let target = root.join("target");
        crate::native_fs::private_directories(&target, false).unwrap();

        let bootstrap = Bootstrap::open(&config, &data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        let meeting = storage.create_meeting("途中までコピーする会議").unwrap();
        let operation = Uuid::new_v4().to_string();
        {
            let snapshot = storage.prepare_relocation_snapshot(&|| false).unwrap();
            bootstrap
                .begin_move(
                    &operation,
                    &Uuid::new_v4().to_string(),
                    &target,
                    snapshot.manifest_hash(),
                    0,
                )
                .unwrap();
            let mut placement = bootstrap.pending_placement(&operation, &snapshot).unwrap();
            placement.copy(&snapshot, &|| false).unwrap();
        }
        assert!(target.join("meetings.sqlite3").is_file());
        assert_eq!(bootstrap.view().unwrap().meeting_root, storage.root());
        drop(storage);
        drop(bootstrap);

        let bootstrap = Bootstrap::open(&config, &data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
        let review = bootstrap
            .prepare_pending_move(&storage, &|| false, &|_| {})
            .unwrap();
        let resumed = review.preview();
        assert_eq!(resumed.operation_id, operation);
        assert!(resumed.resume_allowed, "{:?}", resumed.resume_reason);
        let updates = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = updates.clone();
        let observation = crate::operation_observation::Scope::enter("data", move |progress| {
            captured.borrow_mut().push(progress);
        });
        let receipt = review
            .resume(
                &bootstrap,
                &storage,
                &resumed.confirmation_id,
                &|| false,
                &|_| {},
            )
            .unwrap();
        drop(observation);
        assert!(updates.borrow().iter().any(|progress| {
            progress.stage == "relocation_copy"
                && progress.completed > 0
                && progress.total == Some(progress.completed)
        }));
        assert_eq!(receipt.destination, target);
        assert!(receipt.restart_required);
        drop(storage);
        drop(bootstrap);

        let bootstrap = Bootstrap::open(&config, &data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        assert_eq!(storage.root(), receipt.destination);
        assert!(storage.get_meeting(&meeting.id).unwrap().is_some());
        assert!(data.join("meetings.sqlite3").is_file());
    }
}
