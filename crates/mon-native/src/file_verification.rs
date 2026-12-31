//! File identities and job-scoped hash evidence shared by native callers.
use crate::fs::Metadata;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};

pub mod record;
pub mod verification;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static HASHED: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// ファイル全体を読んでハッシュしたことを記録する。試験が読む回数を数えるためのもので、
/// 製品の構成では何もしない。
pub fn note_hashed(size: u64) {
    #[cfg(any(test, feature = "test-support"))]
    HASHED.with(|sizes| sizes.borrow_mut().push(size));
    let _ = size;
}

/// 試験用：このスレッドが前回の呼び出し以降に全量をハッシュしたファイルの大きさ。
#[cfg(any(test, feature = "test-support"))]
pub fn take_hashed_sizes() -> Vec<u64> {
    HASHED.with(|sizes| sizes.take())
}

/// Identity of the file's data as far as metadata can tell: object identity,
/// size and modification time. The change time (Unix ctime, NTFS ChangeTime) is
/// deliberately left out: it also moves on operations that do not touch the
/// data (permissions, extended attributes such as Windows Smart App Control's
/// `$KERNEL.SMARTLOCKER.ORIGINCLAIM`), so it would report unchanged files as
/// modified. Content is proven by SHA-256, not by this stamp.
pub fn stamp(m: &Metadata) -> String {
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

/// The size, modification time and identity of a file, for telling later
/// whether it is still the file that was read. No content is read.
pub struct StableFile {
    path: PathBuf,
    metadata: crate::fs::Metadata,
}

impl StableFile {
    pub fn observe(path: &Path) -> Result<Self, String> {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        let metadata = crate::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        Ok(Self { path, metadata })
    }

    /// Hashes the file. What it looked like before the read is adopted only if
    /// it still does afterwards.
    pub fn capture(
        path: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(Fingerprint, Self), String> {
        let before = Self::observe(path)?;
        let proof = Fingerprint::capture(&before.path, cancelled)?;
        before.verify()?;
        Ok((proof, before))
    }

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
            metadata,
        })
    }

    /// Compares the path with what was observed.
    pub fn verify(&self) -> Result<(), String> {
        self.require_same(&crate::fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?)
    }

    /// Compares an open handle with what was observed.
    pub fn verify_open(&self, file: &File) -> Result<(), String> {
        self.require_same(&crate::fs::metadata(file).map_err(|e| e.to_string())?)
    }

    fn require_same(&self, current: &crate::fs::Metadata) -> Result<(), String> {
        if current.len() != self.metadata.len()
            || current.modified().map_err(|e| e.to_string())?
                != self.metadata.modified().map_err(|e| e.to_string())?
        {
            return Err("実行中にモデル・実行ファイルが変更されました".into());
        }
        #[cfg(any(unix, windows))]
        {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            if current.dev() != self.metadata.dev() || current.ino() != self.metadata.ino() {
                return Err("実行中にモデル・実行ファイルが差し替えられました".into());
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod stable_file_tests {
    use super::*;
    #[cfg(windows)]
    use std::process::Command;

    #[test]
    fn change_time_only_update_keeps_the_watch_valid_but_a_moved_mtime_is_rejected() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().canonicalize().unwrap().join("worker");
        std::fs::write(&path, b"original").unwrap();
        let proof = Fingerprint::capture(&path, &|| false).unwrap();
        let watched = StableFile::watch(&proof).unwrap();
        crate::change_time::advance(&path);
        watched.verify().unwrap();
        proof.verify(&|| false).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&path, b"tampered").unwrap();
        assert!(watched.verify().is_err());
        assert!(proof.verify(&|| false).is_err());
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
