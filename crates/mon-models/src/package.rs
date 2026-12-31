//! Read-only manual package preflight. Never executes package binaries, installs
//! files, modifies jobs/settings, accesses the network, or grants AI readiness.
use mon_native::fs::Metadata;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::inspection::{check_file_size, decode_manifest, MAX_MANIFEST};
pub use crate::inspection::{review_hash, FileReport, Report};
pub use crate::manifest::{relative, PackageManifestExt, MANIFEST};

pub use mon_contracts::{Engine, PackageFile, PackageManifest, Role, Target};
fn check(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("モデルの事前検査を取り消しました".into())
    } else {
        Ok(())
    }
}
fn unchanged(before: &Metadata, after: &Metadata) -> Result<(), String> {
    let mut same = before.is_file() == after.is_file()
        && before.is_dir() == after.is_dir()
        && before.len() == after.len()
        && before.modified().map_err(|e| e.to_string())?
            == after.modified().map_err(|e| e.to_string())?;
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        same &= before.dev() == after.dev() && before.ino() == after.ino();
    }
    if same {
        Ok(())
    } else {
        Err("検査中にモデルパッケージが変更されました".into())
    }
}
pub struct Source {
    pub file: File,
    parents: Vec<(PathBuf, Metadata)>,
    path: PathBuf,
    before: Metadata,
    #[cfg(windows)]
    _pins: Vec<File>,
}
impl Source {
    pub fn open(root: &Path, relative: &str) -> Result<Self, String> {
        Self::open_impl(root, relative, false)
    }
    #[cfg(windows)]
    pub fn open_bundled(root: &Path, relative: &str) -> Result<Self, String> {
        Self::open_impl(root, relative, true)
    }
    fn open_impl(root: &Path, relative: &str, bundled: bool) -> Result<Self, String> {
        #[cfg(not(windows))]
        let _ = bundled;
        if relative != MANIFEST && !crate::manifest::relative(relative) {
            return Err("モデル素材の相対パスが不正です".into());
        }
        #[cfg(windows)]
        let (pins, bundled_file) = {
            let path = mon_native::fs::join(root, relative);
            if bundled {
                let (file, pins) = mon_native::windows_files::read_bundled(&path)?;
                (pins, Some(file))
            } else {
                (
                    mon_native::windows_files::parents(path.parent().ok_or("親がありません")?)?,
                    None,
                )
            }
        };
        let mut path = root.to_path_buf();
        let mut parents = Vec::new();
        let parts = relative.split('/').collect::<Vec<_>>();
        for part in parts {
            let info = mon_native::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if !info.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != path {
                return Err("モデルの親フォルダーにリンクまたは変更があります".into());
            }
            parents.push((path.clone(), info));
            path.push(part);
        }
        let before = mon_native::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !before.is_file() {
            return Err("モデルはリンクではない通常ファイルで指定してください".into());
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(not(windows))]
        let file = options.open(&path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let file = match bundled_file {
            Some(file) => file,
            None => mon_native::windows_files::read(&path, false)?,
        };
        unchanged(
            &before,
            &mon_native::fs::metadata(&file).map_err(|e| e.to_string())?,
        )?;
        let source = Self {
            file,
            parents,
            path,
            before,
            #[cfg(windows)]
            _pins: pins,
        };
        source.verify()?;
        Ok(source)
    }
    pub fn verify(&self) -> Result<(), String> {
        unchanged(
            &self.before,
            &mon_native::fs::metadata(&self.file).map_err(|e| e.to_string())?,
        )?;
        unchanged(
            &self.before,
            &mon_native::fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?,
        )?;
        for (path, metadata) in &self.parents {
            let now = mon_native::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            if !now.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != *path {
                return Err("検査中にモデルの親フォルダーが変更されました".into());
            }
            unchanged(metadata, &now)?;
        }
        Ok(())
    }
}

/// Where the SHA-256 of each file in a report comes from.
#[derive(Clone, Copy)]
enum Content {
    /// Read the file, unless its record still holds.
    Verify,
    /// The declared one, which the writer of the file has already checked.
    Written,
}
pub fn inspect(directory: &Path, cancelled: &impl Fn() -> bool) -> Result<Report, String> {
    inspect_for_target(directory, Target::current()?, cancelled)
}
/// The report of a package whose every file was checked against its declared
/// SHA-256 while it was written, as a download does. The content is not read
/// back; the manifest, the links and the sizes are still checked.
pub fn inspect_written(directory: &Path, cancelled: &impl Fn() -> bool) -> Result<Report, String> {
    read_package(directory, Target::current()?, Content::Written, cancelled)
}
fn inspect_for_target(
    directory: &Path,
    target: Target,
    cancelled: &impl Fn() -> bool,
) -> Result<Report, String> {
    read_package(directory, target, Content::Verify, cancelled)
}
fn read_package(
    directory: &Path,
    target: Target,
    content: Content,
    cancelled: &impl Fn() -> bool,
) -> Result<Report, String> {
    check(cancelled)?;
    if !directory.is_absolute()
        || !mon_native::fs::symlink_metadata(directory)
            .map_err(|e| e.to_string())?
            .is_dir()
    {
        return Err(
            "モデルパッケージはリンクではないフォルダーの絶対パスで指定してください".into(),
        );
    }
    let root = directory.canonicalize().map_err(|e| e.to_string())?;
    let mut manifest_file = Source::open(&root, MANIFEST)?;
    if manifest_file.before.len() > MAX_MANIFEST as u64 {
        return Err("モデルmanifestは64KiB以内です".into());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut manifest_file.file)
        .take(MAX_MANIFEST as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    manifest_file.verify()?;
    let manifest = decode_manifest(&bytes)?;
    let report = inspect_bytes(&root, manifest, &bytes, target, content, cancelled)?;
    manifest_file.verify()?;
    Ok(report)
}

/// A GUI declaration is held in memory, not written into a user's source folder.
/// Canonical bytes are copied only after separate placement consent. These are
/// user declarations, never publisher hashes or download provenance.
pub fn inspect_declared(
    directory: &Path,
    manifest: &PackageManifest,
    cancelled: &impl Fn() -> bool,
) -> Result<Report, String> {
    check(cancelled)?;
    if !directory.is_absolute()
        || !mon_native::fs::symlink_metadata(directory)
            .map_err(|e| e.to_string())?
            .is_dir()
    {
        return Err("モデルの取り込み元には通常フォルダーの絶対パスが必要です".into());
    }
    let root = directory.canonicalize().map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    inspect_bytes(
        &root,
        manifest.clone(),
        &bytes,
        Target::current()?,
        Content::Verify,
        cancelled,
    )
}

fn inspect_bytes(
    root: &Path,
    manifest: PackageManifest,
    bytes: &[u8],
    target: Target,
    content: Content,
    cancelled: &impl Fn() -> bool,
) -> Result<Report, String> {
    if bytes.len() > MAX_MANIFEST {
        return Err("モデルmanifestは64KiB以内です".into());
    }
    manifest.validate(target)?;
    let mut files = Vec::new();
    let mut total = 0_u64;
    let mut sources = Vec::new();
    for entry in &manifest.files {
        check(cancelled)?;
        let mut source = Source::open(root, &entry.relative_path)?;
        let size = source.before.len();
        check_file_size(entry, size)?;
        let actual_hash = match content {
            Content::Verify => mon_native::file_verification::verification::hash(
                &source.path,
                &mut source.file,
                cancelled,
                true,
            )?,
            Content::Written => entry
                .expected_hash
                .clone()
                .ok_or("書き込み時に照合するSHAがありません")?,
        };
        source.verify()?;
        let file = FileReport::from_observation(entry, size, actual_hash)?;
        total = total
            .checked_add(size)
            .filter(|n| *n <= i64::MAX as u64)
            .ok_or("モデルパッケージ容量が範囲外です")?;
        files.push(file);
        sources.push(source);
    }
    check(cancelled)?;
    for source in &sources {
        source.verify()?;
    }
    Report::from_verified_files(manifest, bytes, files, total)
}

type Active = Option<(String, Arc<AtomicBool>)>;
#[derive(Default)]
struct OperationState {
    active: Active,
    cancelled_tokens: std::collections::VecDeque<String>,
}
#[derive(Default)]
pub struct Inspector(Arc<Mutex<OperationState>>);
pub struct InspectionGuard {
    owner: Arc<Mutex<OperationState>>,
    token: String,
    cancel: Arc<AtomicBool>,
}
impl Inspector {
    pub fn status(&self, token: &str) -> Result<(bool, bool), String> {
        if !uuid::Uuid::parse_str(token).is_ok_and(|id| id.to_string() == token) {
            return Err("モデル操作のIDが不正です".into());
        }
        let state = self
            .0
            .lock()
            .map_err(|_| "モデル検査ロックを取得できません")?;
        Ok((
            state.active.as_ref().is_some_and(|(id, _)| id == token),
            state.cancelled_tokens.iter().any(|id| id == token),
        ))
    }

    pub fn begin(&self, token: &str) -> Result<InspectionGuard, String> {
        if !uuid::Uuid::parse_str(token).is_ok_and(|id| id.to_string() == token) {
            return Err("モデル検査の操作IDが不正です".into());
        }
        let mut active = self
            .0
            .lock()
            .map_err(|_| "モデル検査ロックを取得できません")?;
        if active.cancelled_tokens.iter().any(|id| id == token) {
            return Err("取消済みのモデル操作です。新しい操作で再試行してください".into());
        }
        if active.active.is_some() {
            return Err("別のモデル検査が進行中です。完了または取消を待ってください".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        active.active = Some((token.into(), cancel.clone()));
        Ok(InspectionGuard {
            owner: self.0.clone(),
            token: token.into(),
            cancel,
        })
    }
    pub fn cancel(&self, token: &str) -> Result<(), String> {
        if !uuid::Uuid::parse_str(token).is_ok_and(|id| id.to_string() == token) {
            return Err("モデル操作のIDが不正です".into());
        }
        let mut active = self
            .0
            .lock()
            .map_err(|_| "モデル検査ロックを取得できません")?;
        if let Some((id, flag)) = &active.active {
            if id == token {
                flag.store(true, Ordering::Release);
            }
        }
        // A navigation/cancel IPC can arrive before the start IPC is handled.
        // Keep a bounded tombstone so that late start cannot begin a large copy.
        if !active.cancelled_tokens.iter().any(|id| id == token) {
            if active.cancelled_tokens.len() >= 128 {
                active.cancelled_tokens.pop_front();
            }
            active.cancelled_tokens.push_back(token.into());
        }
        Ok(())
    }
}
impl InspectionGuard {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}
impl Drop for InspectionGuard {
    fn drop(&mut self) {
        let mut active = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .active
            .as_ref()
            .is_some_and(|(id, _)| id == &self.token)
        {
            active.active = None;
        }
    }
}

#[cfg(test)]
mod tests;
