//! File evidence retained across startup placement and recovery.
use super::{
    files::{directory, regular},
    Identity,
};
use crate::hash::sha256_hex;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct ModelBinding {
    path: PathBuf,
    identity: Result<Identity, String>,
}

impl ModelBinding {
    pub fn admit(path: &Path, expected: &Identity) -> Self {
        Self {
            path: path.into(),
            identity: directory(path).and_then(|metadata| {
                expected.admit(&metadata, "復元したモデルのフォルダーが変わりました")
            }),
        }
    }

    pub fn from_identity(path: PathBuf, identity: Identity) -> Self {
        Self {
            path,
            identity: Ok(identity),
        }
    }

    pub fn models_root(&self) -> &Path {
        &self.path
    }

    pub fn verify_models(&self) -> Result<(), String> {
        let expected = self.identity.as_ref().map_err(Clone::clone)?;
        if !expected.matches(&directory(&self.path)?) {
            return Err("復元したモデルのフォルダーが変わりました".into());
        }
        Ok(())
    }
}

pub struct ContentGuard {
    files: Vec<(PathBuf, Option<String>)>,
}
impl ContentGuard {
    pub fn capture(root: &Path) -> Result<Self, String> {
        let mut files = Vec::new();
        for name in [
            crate::layout::DATABASE,
            crate::layout::DATABASE_WAL,
            crate::layout::DATABASE_JOURNAL,
        ] {
            let path = root.join(name);
            let proof = content_proof(&path)?.map(|(proof, _)| proof);
            files.push((path, proof));
        }
        Ok(Self { files })
    }

    pub fn verify(&self) -> Result<(), String> {
        for (path, expected) in &self.files {
            let now = content_proof(path)?;
            let unchanged = match (expected, now) {
                (Some(expected), Some((now, _))) => *expected == now,
                (None, None) => true,
                // SQLite can create its empty WAL on the first read of an
                // existing WAL-mode DB. It has not changed any committed data.
                (None, Some((_, 0))) => path
                    .file_name()
                    .is_some_and(|n| n == crate::layout::DATABASE_WAL),
                _ => false,
            };
            if !unchanged {
                return Err("SQLite接続中に復旧対象のDBまたはWALが変更されています".into());
            }
        }
        Ok(())
    }
}
fn content_proof(path: &Path) -> Result<Option<(String, u64)>, String> {
    let m = match crate::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !regular(&m, false) {
        return Err("復旧対象の制御ファイルの実体が不正です".into());
    }
    let bytes = serde_json::to_vec(&serde_json::json!([
        Identity::read(&m)?,
        m.len(),
        m.mode(),
        m.mtime(),
        m.mtime_nsec()
    ]))
    .map_err(|e| e.to_string())?;
    Ok(Some((sha256_hex(&bytes), m.len())))
}
pub fn observation(root: &Path) -> Result<String, String> {
    let mut files = Vec::new();
    for name in [
        crate::layout::DATABASE,
        crate::layout::DATABASE_WAL,
        crate::layout::DATABASE_SHM,
        crate::layout::DATABASE_JOURNAL,
    ] {
        let metadata = match crate::fs::symlink_metadata(root.join(name)) {
            Ok(metadata) => Some(metadata),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        if let Some(m) = metadata {
            if !regular(&m, false) {
                return Err("復旧対象DBの制御ファイルが不正です".into());
            }
            files.push(serde_json::json!([
                name,
                Identity::read(&m)?,
                m.len(),
                m.mode(),
                m.mtime(),
                m.mtime_nsec()
            ]));
        } else {
            files.push(serde_json::json!([name, null]));
        }
    }
    Ok(sha256_hex(
        &serde_json::to_vec(&files).map_err(|e| e.to_string())?,
    ))
}
pub fn verify_observation(root: &Path, expected: &str) -> Result<(), String> {
    if observation(root)? != expected {
        return Err("復旧の検査中にDBまたはWALが変更されています。保存先を更新しません".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_time_only_update_of_the_database_files_is_not_a_change() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let database = root.join(crate::layout::DATABASE);
        std::fs::write(&database, b"database").unwrap();
        let guard = ContentGuard::capture(&root).unwrap();
        let observed = observation(&root).unwrap();

        crate::change_time::advance(&database);
        guard.verify().unwrap();
        verify_observation(&root, &observed).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&database, b"rewritten database").unwrap();
        assert!(guard.verify().is_err());
        assert!(verify_observation(&root, &observed).is_err());
    }
}
