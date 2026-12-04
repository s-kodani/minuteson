//! File identities and job-scoped hash evidence shared by native callers.
use crate::fs::Metadata;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};

pub mod verification;

pub fn stamp(m: &Metadata) -> String {
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec()
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        format!("{}:{:?}:{:?}", m.len(), m.modified(), m.created())
    }
}
/// The data-bearing part of `stamp`: object identity, size and modification
/// time. A difference only in change time (for example Windows Code Integrity
/// recording its signature cache attribute on an executable's first image
/// load) never proves unchanged bytes by itself; callers must re-hash first.
pub fn content_stamp(m: &Metadata) -> String {
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec()
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        format!("{}:{:?}", m.len(), m.modified())
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Fingerprint {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

impl Fingerprint {
    pub fn capture(path: &Path, cancelled: &impl Fn() -> bool) -> Result<Self, String> {
        Self::capture_mode(path, cancelled, false)
    }
    pub fn capture_retained(path: &Path, cancelled: &impl Fn() -> bool) -> Result<Self, String> {
        Self::capture_mode(path, cancelled, true)
    }
    fn capture_mode(
        path: &Path,
        cancelled: &impl Fn() -> bool,
        retain: bool,
    ) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("モデル・実行ファイルには絶対パスが必要です".into());
        }
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if path.to_str().is_none() {
            return Err("パスを文字列として保存できません".into());
        }
        let mut file = File::open(&path).map_err(|e| e.to_string())?;
        let before = crate::fs::metadata(&file).map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() == 0 {
            return Err("モデル・実行ファイルが空または通常ファイルではありません".into());
        }
        let digest = verification::hash(&path, &mut file, cancelled, retain)?;
        let after = crate::fs::metadata(&file).map_err(|e| e.to_string())?;
        if stamp(&before) != stamp(&after)
            || before.len() != after.len()
            || before.modified().map_err(|e| e.to_string())?
                != after.modified().map_err(|e| e.to_string())?
        {
            return Err("照合中にモデル・実行ファイルが変更されました".into());
        }
        Ok(Self {
            path,
            size: before.len(),
            sha256: digest,
        })
    }

    pub fn verify(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        if *self != Self::capture_mode(&self.path, cancelled, true)? {
            return Err("固定したモデル・実行ファイルのハッシュが一致しません".into());
        }
        Ok(())
    }
}

pub struct StableFile {
    path: PathBuf,
    size: u64,
    sha256: String,
    // Re-based only after a change-time-only difference was physically re-hashed.
    metadata: std::sync::Mutex<crate::fs::Metadata>,
}

/// Physically confirm that a file whose only observed difference is its
/// metadata change time still holds the pinned bytes, and return the settled
/// metadata. Windows Code Integrity writes a signature-cache extended attribute
/// (`$KERNEL.PURGE.ESBCACHE`) on an executable's first image load, updating
/// NTFS ChangeTime without touching content. This never consults the job
/// verification cache, so callers may hold that cache while re-hashing.
fn reverify_change_time(
    path: &Path,
    content: &str,
    size: u64,
    sha256: &str,
) -> Result<crate::fs::Metadata, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let before = crate::fs::metadata(&file).map_err(|e| e.to_string())?;
    if !before.is_file() || before.len() != size || content_stamp(&before) != content {
        return Err("固定したモデル・実行ファイルの実体が一致しません".into());
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 65536];
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let after = crate::fs::metadata(&file).map_err(|e| e.to_string())?;
    if stamp(&before) != stamp(&after)
        || mon_core::hash::sha256_output_hex(hash.finalize()) != sha256
    {
        return Err("固定したモデル・実行ファイルのハッシュが一致しません".into());
    }
    Ok(before)
}

impl StableFile {
    pub fn watch(proof: &Fingerprint) -> Result<Self, String> {
        let metadata = crate::fs::symlink_metadata(&proof.path).map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || metadata.len() != proof.size
            || proof.path.canonicalize().map_err(|e| e.to_string())? != proof.path
        {
            return Err("固定したモデル・実行ファイルが変更されています".into());
        }
        Ok(Self {
            path: proof.path.clone(),
            size: proof.size,
            sha256: proof.sha256.clone(),
            metadata: std::sync::Mutex::new(metadata),
        })
    }

    pub fn verify(&self) -> Result<(), String> {
        let current = crate::fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?;
        let mut baseline = self
            .metadata
            .lock()
            .map_err(|_| "モデル・実行ファイルの監視状態が不正です".to_string())?;
        if current.len() != baseline.len()
            || current.modified().map_err(|e| e.to_string())?
                != baseline.modified().map_err(|e| e.to_string())?
        {
            return Err("実行中にモデル・実行ファイルが変更されました".into());
        }
        #[cfg(any(unix, windows))]
        {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            if current.dev() != baseline.dev() || current.ino() != baseline.ino() {
                return Err("実行中にモデル・実行ファイルが差し替えられました".into());
            }
            if current.ctime() != baseline.ctime() || current.ctime_nsec() != baseline.ctime_nsec()
            {
                // A change time alone is a reason to re-read, not proof of
                // replacement: content restored under an old mtime still fails here.
                let content = content_stamp(&baseline);
                *baseline = reverify_change_time(&self.path, &content, self.size, &self.sha256)
                    .map_err(|_| "実行中にモデル・実行ファイルが差し替えられました".to_string())?;
            }
        }
        Ok(())
    }
}
/// Update only a file's metadata change time, as Windows Code Integrity does
/// when it caches an executable's signature on first launch.
#[cfg(test)]
fn touch_change_time(path: &Path) {
    let change_time = |path: &Path| {
        let m = crate::fs::symlink_metadata(path).unwrap();
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        (m.ctime(), m.ctime_nsec(), content_stamp(&m))
    };
    let before = change_time(path);
    // Leave the original (NTFS or coarse kernel) clock tick so the change
    // time is distinct.
    std::thread::sleep(std::time::Duration::from_millis(50));
    let original = std::fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(original.mode() ^ 0o100)
    };
    #[cfg(windows)]
    let changed = {
        let mut changed = original.clone();
        changed.set_readonly(true);
        changed
    };
    std::fs::set_permissions(path, changed).unwrap();
    std::fs::set_permissions(path, original).unwrap();
    let after = change_time(path);
    assert_ne!(
        (before.0, before.1),
        (after.0, after.1),
        "change time must move"
    );
    assert_eq!(before.2, after.2, "content identity must not move");
}

#[cfg(test)]
mod stable_file_tests {
    use super::*;
    #[cfg(windows)]
    use std::process::Command;

    #[test]
    fn change_time_only_update_is_rehashed_but_restored_mtime_tamper_is_rejected() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().canonicalize().unwrap().join("worker");
        std::fs::write(&path, b"original").unwrap();
        let proof = Fingerprint::capture(&path, &|| false).unwrap();
        let watched = StableFile::watch(&proof).unwrap();
        touch_change_time(&path);
        watched.verify().unwrap();
        // The settled baseline is reused without another physical change.
        watched.verify().unwrap();

        let old = crate::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&path, b"tampered").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert!(watched.verify().is_err());
    }

    #[test]
    fn renamed_replacement_with_identical_bytes_is_still_rejected() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let path = root.join("worker");
        std::fs::write(&path, b"original").unwrap();
        let proof = Fingerprint::capture(&path, &|| false).unwrap();
        let watched = StableFile::watch(&proof).unwrap();
        let old = crate::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::rename(&path, root.join("retained")).unwrap();
        std::fs::write(&path, b"original").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert!(watched.verify().is_err());
    }

    /// Regression for the Microsoft Store build: launching a freshly copied
    /// executable lets Code Integrity add `$KERNEL.PURGE.ESBCACHE`, which moves
    /// NTFS ChangeTime while the bytes stay identical.
    #[cfg(windows)]
    #[test]
    fn first_launch_of_freshly_copied_executable_keeps_its_watch_valid() {
        let system = std::env::var_os("SystemRoot").unwrap();
        let source = PathBuf::from(system).join("System32").join("whoami.exe");
        let t = tempfile::tempdir().unwrap();
        let path = t.path().canonicalize().unwrap().join("probe.exe");
        std::fs::copy(&source, &path).unwrap();
        let proof = Fingerprint::capture(&path, &|| false).unwrap();
        let watched = StableFile::watch(&proof).unwrap();
        let status = Command::new(&path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        watched.verify().unwrap();
        proof.verify(&|| false).unwrap();
    }
}
