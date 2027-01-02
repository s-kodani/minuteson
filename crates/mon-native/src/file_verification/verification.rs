//! Job-owned verification evidence. Directory inventories are still checked by
//! their callers; only physical-file hashing is shared. Nothing here survives a
//! job; hashes that do are kept by [`super::record`].
use super::{record, Fingerprint, StableFile};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
};
thread_local! { static CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) }; }

#[cfg(any(test, feature = "test-support"))]
pub fn physical_hash_bytes() -> u64 {
    CACHE.with(|cache| cache.borrow().as_ref().unwrap().bytes)
}

#[derive(Default)]
struct Cache {
    entries: BTreeMap<PathBuf, Entry>,
    hits: u64,
    bytes: u64,
    reused_bytes: u64,
    hash_ms: u128,
    inventories: BTreeMap<PathBuf, Vec<Item>>,
}
struct Entry {
    proof: Fingerprint,
    watched: StableFile,
    audit: File,
    stamp: String,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Item {
    path: PathBuf,
    stamp: String,
    file: bool,
}
pub struct Scope {
    enabled: bool,
    owns: bool,
    started: std::time::Instant,
    final_ms: std::cell::Cell<u128>,
}
impl Scope {
    pub fn enter(enabled: bool) -> Result<Self, String> {
        if enabled {
            CACHE.with(|c| -> Result<(), String> {
                if c.borrow().is_some() {
                    return Err("ファイル検証セッションが重複しています".into());
                }
                *c.borrow_mut() = Some(Cache::default());
                Ok(())
            })?;
        }
        Ok(Self {
            enabled,
            owns: enabled,
            started: std::time::Instant::now(),
            final_ms: std::cell::Cell::new(0),
        })
    }
    /// Admission helpers share the enclosing operation's evidence. Each
    /// commit still invokes finish(), which checks that retained files stayed.
    pub fn join_or_enter(enabled: bool) -> Result<Self, String> {
        if enabled && CACHE.with(|c| c.borrow().is_some()) {
            let mut scope = Self::enter(false)?;
            scope.enabled = true;
            return Ok(scope);
        }
        Self::enter(enabled)
    }
    /// Checks that the package layouts and the size, modification time and
    /// identity of the retained files are still the verified ones. Content is
    /// not read again.
    pub fn finish(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if cancelled() {
            return Err(mon_core::cancellation::FILE_CHECK.into());
        }
        let final_started = std::time::Instant::now();
        let result = CACHE.with(|c| {
            final_check(
                c.borrow_mut()
                    .as_mut()
                    .ok_or("検証セッションがありません")?,
            )
        });
        self.final_ms.set(final_started.elapsed().as_millis());
        result
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        if self.owns {
            if let Some(c) = CACHE.with(|c| c.borrow_mut().take()) {
                mon_core::observation::detail(mon_core::observation::DetailContext::Current("analysis"),"stopped","info",self.started.elapsed(),&serde_json::json!({"event":"ファイル検証共有終了","fileCount":c.entries.len(),"verificationHits":c.hits,"physicalHashBytes":c.bytes,"hashReusedBytes":c.reused_bytes,"initialHashMs":c.hash_ms,"finalVerificationMs":self.final_ms.get()}).to_string());
            }
        }
    }
}
fn final_check(cache: &mut Cache) -> Result<(), String> {
    let Cache {
        inventories,
        entries,
        ..
    } = cache;
    for (path, inventory) in inventories.iter_mut() {
        let current = inventory_of(path)?;
        same_inventory(inventory, &current)?;
        *inventory = current;
    }
    for e in entries.values() {
        e.watched.verify()?;
        verify_audit(e)?;
    }
    Ok(())
}
fn verify_audit(e: &Entry) -> Result<(), String> {
    let current = crate::fs::metadata(&e.audit).map_err(|e| e.to_string())?;
    if super::stamp(&current) != e.stamp {
        return Err("処理中に検証済みファイルが変更されました".into());
    }
    Ok(())
}
/// Package inventories stay strict about added, removed or rewritten entries.
fn same_inventory(old: &[Item], current: &[Item]) -> Result<(), String> {
    if old != current {
        return Err("処理中にモデルパッケージの構成が変更されました".into());
    }
    Ok(())
}
pub fn hash(
    path: &Path,
    file: &mut File,
    cancelled: &impl Fn() -> bool,
    retain: bool,
) -> Result<String, String> {
    if cancelled() {
        return Err(mon_core::cancellation::FILE_CHECK.into());
    }
    let before = crate::fs::metadata(&file).map_err(|e| e.to_string())?;
    let identity = super::stamp(&before);
    let hit = CACHE.with(|c| -> Result<Option<String>, String> {
        let mut c = c.borrow_mut();
        let Some(c) = c.as_mut() else { return Ok(None) };
        if let Some(e) = c.entries.get_mut(path) {
            e.watched.verify()?;
            verify_audit(e)?;
            if e.stamp != identity {
                return Err("検証済みファイルが差し替えられました".into());
            }
            let hash = e.proof.sha256.clone();
            c.hits += 1;
            c.reused_bytes += e.proof.size;
            return Ok(Some(hash));
        }
        Ok(None)
    })?;
    if let Some(h) = hit {
        return Ok(h);
    }
    let recorded = record::lookup(path, &identity);
    let hash_started = std::time::Instant::now();
    let read = recorded.is_none();
    let hash = match recorded {
        Some(hash) => hash,
        None => {
            let hash = read_hash(file, cancelled)?;
            if super::stamp(&crate::fs::metadata(&file).map_err(|e| e.to_string())?) != identity {
                return Err("照合中にファイルが変更されました".into());
            }
            record::save(path, &identity, &hash);
            hash
        }
    };
    CACHE.with(|c| -> Result<(), String> {
        if let Some(c) = c.borrow_mut().as_mut() {
            if read {
                c.bytes += before.len();
                c.hash_ms += hash_started.elapsed().as_millis();
            } else {
                c.reused_bytes += before.len();
            }
            if retain && c.entries.len() < 128 {
                let proof = Fingerprint {
                    path: path.into(),
                    size: before.len(),
                    sha256: hash.clone(),
                };
                let watched = StableFile::watch(&proof)?;
                c.entries.insert(
                    path.into(),
                    Entry {
                        proof,
                        watched,
                        audit: file.try_clone().map_err(|e| e.to_string())?,
                        stamp: identity,
                    },
                );
            }
        }
        Ok(())
    })?;
    Ok(hash)
}
fn read_hash(file: &mut File, cancelled: &impl Fn() -> bool) -> Result<String, String> {
    file.rewind().map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut size = 0;
    loop {
        if cancelled() {
            return Err(mon_core::cancellation::FILE_CHECK.into());
        }
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hash.update(&buffer[..n]);
    }
    super::note_hashed(size);
    Ok(mon_core::hash::sha256_output_hex(hash.finalize()))
}

fn inventory_of(root: &Path) -> Result<Vec<Item>, String> {
    let mut pending = vec![root.to_path_buf()];
    let mut result = Vec::new();
    while let Some(path) = pending.pop() {
        let m = crate::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if m.file_type().is_symlink() {
            return Err("モデルパッケージ内にリンクがあります".into());
        }
        result.push(Item {
            path: path.clone(),
            stamp: super::stamp(&m),
            file: m.is_file(),
        });
        if result.len() > 16384 {
            return Err("モデルパッケージの構成上限です".into());
        }
        if m.is_dir() {
            for e in std::fs::read_dir(path).map_err(|e| e.to_string())? {
                pending.push(e.map_err(|e| e.to_string())?.path());
            }
        }
    }
    result.sort();
    Ok(result)
}
pub fn inventory(root: &Path) -> Result<(), String> {
    if !CACHE.with(|c| c.borrow().is_some()) {
        return Ok(());
    }
    let value = inventory_of(root)?;
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let Cache { inventories, .. } = c.as_mut().ok_or("検証セッションがありません")?;
        if let Some(old) = inventories.get_mut(root) {
            same_inventory(old, &value)?;
            *old = value;
        } else {
            inventories.insert(root.into(), value);
        }
        Ok(())
    })
}
// Release evidence only for a completed, verified disposable input. Models and
// durable artifacts remain retained until the final job-wide physical check.
pub fn release(path: &Path) -> Result<(), String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(cache) = c.as_mut() {
            if let Some(e) = cache.entries.get_mut(&path) {
                e.watched.verify()?;
                verify_audit(e)?;
            }
            cache.entries.remove(&path);
        }
        Ok(())
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verification_shares_hashes_and_detects_restored_time_and_inventory_changes() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("model");
        std::fs::write(&p, b"original").unwrap();
        let proof = Fingerprint::capture(&p, &|| false).unwrap();
        let scope = Scope::enter(true).unwrap();
        inventory(t.path()).unwrap();
        proof.verify(&|| false).unwrap();
        proof.verify(&|| false).unwrap();
        assert_eq!(CACHE.with(|c| c.borrow().as_ref().unwrap().hits), 1);
        scope.finish(&|| false).unwrap();
        let old = crate::fs::metadata(&p).unwrap().modified().unwrap();
        std::fs::write(&p, b"tampered").unwrap();
        let restore = File::options().write(true).open(&p).unwrap();
        restore
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        // Same identity, length and modification time: the end of the job
        // compares these and does not read the content again (ADR 0024).
        scope.finish(&|| false).unwrap();
        assert_eq!(physical_hash_bytes(), 8);
        // A cancelled job still does not commit.
        assert!(scope.finish(&|| true).is_err());
        // A rewrite that moves the modification time is rejected.
        restore
            .set_times(
                std::fs::FileTimes::new().set_modified(old + std::time::Duration::from_secs(2)),
            )
            .unwrap();
        assert!(scope.finish(&|| false).is_err());
        drop(restore);
        drop(scope);
        let scope = Scope::enter(true).unwrap();
        inventory(t.path()).unwrap();
        std::fs::write(t.path().join("unknown"), b"extra").unwrap();
        assert!(inventory(t.path()).is_err());
        assert!(scope.finish(&|| false).is_err());
    }
    #[test]
    fn change_time_only_update_of_retained_file_is_accepted_across_reuse_inventory_and_finish() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let p = root.join("worker");
        std::fs::write(&p, b"original").unwrap();
        let scope = Scope::enter(true).unwrap();
        inventory(&root).unwrap();
        let proof = Fingerprint::capture_retained(&p, &|| false).unwrap();
        // Same bytes, length and mtime: only the change time moved, as after
        // the first launch of a freshly copied Windows worker.
        crate::change_time::advance(&p);
        proof.verify(&|| false).unwrap();
        inventory(&root).unwrap();
        scope.finish(&|| false).unwrap();
        assert_eq!(CACHE.with(|c| c.borrow().as_ref().unwrap().hits), 1);

        // A rewrite that moves the modification time is still rejected.
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&p, b"tampered").unwrap();
        assert!(proof.verify(&|| false).is_err());
        assert!(inventory(&root).is_err());
        assert!(scope.finish(&|| false).is_err());
    }
    #[test]
    fn change_time_only_update_of_unpinned_package_file_is_accepted_by_inventory() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let p = root.join("unpinned");
        std::fs::write(&p, b"data").unwrap();
        let scope = Scope::enter(true).unwrap();
        inventory(&root).unwrap();
        crate::change_time::advance(&p);
        inventory(&root).unwrap();
        scope.finish(&|| false).unwrap();
    }
    #[test]
    fn temporary_capture_is_not_retained_and_legacy_scopes_remain_disabled() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("temporary");
        std::fs::write(&p, b"data").unwrap();
        let scope = Scope::enter(true).unwrap();
        Fingerprint::capture(&p, &|| false).unwrap();
        std::fs::remove_file(&p).unwrap();
        scope.finish(&|| false).unwrap();
        drop(scope);
        let _scope = Scope::enter(false).unwrap();
        assert!(CACHE.with(|c| c.borrow().is_none()));
    }
}
