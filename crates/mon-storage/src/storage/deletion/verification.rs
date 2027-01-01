//! Operation-local content proofs. Windows pins deny writes but allow our
//! journaled rename/unlink; other platforms always perform the complete hash.
//! `proof` is the cheap form: identity, size and modification time only.
//! The database checks of one audio deletion are kept here as well, and reused
//! only while the database has not changed.
use super::fence::Stamp;
use super::fs::{Directory, Proof};
use crate::storage::deletion::fs::NativeProof as _;
use crate::storage::Storage;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    any::Any,
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs::File,
    io::Read,
    marker::PhantomData,
    rc::Rc,
};

struct Entry {
    proof: Proof,
    sha: String,
    _pin: File,
}
thread_local! { static CACHE: RefCell<Option<VecDeque<Entry>>> = const { RefCell::new(None) }; }
thread_local! { static DATABASE: RefCell<Option<DatabaseChecks>> = const { RefCell::new(None) }; }
pub struct Scope(Option<VecDeque<Entry>>);
impl Scope {
    pub fn enter() -> Self {
        Self(CACHE.with(|c| c.replace(Some(VecDeque::new()))))
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        CACHE.with(|c| {
            c.replace(self.0.take());
        });
    }
}

struct DatabaseChecks {
    connection: usize,
    stamp: Option<Stamp>,
    results: HashMap<String, Rc<dyn Any>>,
}
/// 削除の操作と起動の確認は、DB 全体の同じ検査を何度も呼ぶ。この値がある間は、DB が変わって
/// いなければ直前の結果を使う。対象は指定した接続だけに限る。借用している間は閉じられないので、
/// 別の DB の接続を同じものと取り違えない。
pub(super) struct DatabaseScope<'a>(Option<DatabaseChecks>, PhantomData<&'a ()>);
impl<'a> DatabaseScope<'a> {
    pub(super) fn enter(storage: &'a Storage) -> Self {
        Self::replace(storage.deletion_fence.connection())
    }
    /// `Storage` を作る前の起動の確認で使う。
    pub(super) fn of(db: &'a Connection) -> Self {
        Self::replace(super::fence::connection_identity(db))
    }
    fn replace(connection: usize) -> Self {
        let checks = DatabaseChecks {
            connection,
            stamp: None,
            results: HashMap::new(),
        };
        Self(DATABASE.with(|c| c.replace(Some(checks))), PhantomData)
    }
}
impl Drop for DatabaseScope<'_> {
    fn drop(&mut self) {
        DATABASE.with(|c| {
            c.replace(self.0.take());
        });
    }
}
/// `check` の結果を返す。DB が前回から変わっていなければ、同じ `key` の結果を使う。
/// `DatabaseScope` の外と、失敗した検査では使い回さない。
///
/// 変更番号を記録するのは、書き込みが確定しているときだけにする。取り消し（ROLLBACK）は
/// 変更番号を戻さないので、途中の状態を記録すると、取り消した後に同じ番号で使ってしまう。
/// トランザクションの中でも番号が記録と同じなら、まだ何も書いておらず、確定した状態と等しい。
pub(super) fn unchanged<T: Clone + 'static>(
    db: &Connection,
    key: impl FnOnce() -> String,
    check: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let connection = super::fence::connection_identity(db);
    if DATABASE.with(|c| c.borrow().as_ref().map(|checks| checks.connection)) != Some(connection) {
        return check();
    }
    // 検査の前に読む。検査中に外から変更されたら、次回は必ず検査し直す。
    let stamp = Stamp::read(db)?;
    let committed = db.is_autocommit();
    let key = key();
    let found = DATABASE.with(|c| {
        let mut checks = c.borrow_mut();
        let checks = checks.as_mut()?;
        if checks.stamp.as_ref() != Some(&stamp) {
            if !committed {
                return None;
            }
            checks.results.clear();
            checks.stamp = Some(stamp.clone());
        }
        checks
            .results
            .get(&key)
            .and_then(|value| value.downcast_ref::<T>())
            .cloned()
    });
    if let Some(value) = found {
        return Ok(value);
    }
    let value = check()?;
    DATABASE.with(|c| {
        if let Some(checks) = c.borrow_mut().as_mut() {
            if checks.stamp.as_ref() == Some(&stamp) {
                checks.results.insert(key, Rc::new(value.clone()));
            }
        }
    });
    Ok(value)
}
pub(crate) fn release_pins() {
    CACHE.with(|c| {
        if let Some(entries) = c.borrow_mut().as_mut() {
            entries.clear();
        }
    });
}
/// 中身を読まずに、ファイルの ID（device・inode、Windows のファイル ID）・大きさ・
/// 更新日時だけを記録する。音声だけの削除は、この記録が確認のときと同じかで照合する。
pub(super) fn proof(
    dir: &Directory,
    leaf: &str,
    check: &impl Fn() -> bool,
) -> Result<Proof, String> {
    cancel(check)?;
    let file = dir.regular(leaf)?;
    let before = Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)?;
    before.validate(false)?;
    dir.verify_file(leaf, &file)?;
    if Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)? != before {
        return Err("検査中にファイルが変更されました".into());
    }
    Ok(before)
}
/// 導入したときの照合の記録と大きさ・更新日時・ファイル ID が同じ重みは読まず、記録した
/// ハッシュを返す。記録がないファイルと変わったファイルは読む。
pub(super) fn recorded_hash(
    dir: &Directory,
    leaf: &str,
    check: &impl Fn() -> bool,
) -> Result<(Proof, String), String> {
    cancel(check)?;
    let mut file = dir.regular(leaf)?;
    let before = Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)?;
    before.validate(false)?;
    let sha = mon_native::file_verification::verification::hash(
        &dir.path().join(leaf),
        &mut file,
        check,
        false,
    )?;
    dir.verify_file(leaf, &file)?;
    if Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)? != before {
        return Err("検査中にファイルが変更されました".into());
    }
    Ok((before, sha))
}
pub(super) fn hash(
    dir: &Directory,
    leaf: &str,
    check: &impl Fn() -> bool,
) -> Result<(Proof, String), String> {
    cancel(check)?;
    #[cfg(windows)]
    let (mut file, protected) = match dir.protected_regular(leaf) {
        Ok(file) => (file, true),
        Err(_) => (dir.regular(leaf)?, false),
    };
    #[cfg(not(windows))]
    let (mut file, protected) = (dir.regular(leaf)?, false);
    let before = Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)?;
    before.validate(false)?;
    if protected {
        let found = CACHE.with(|c| {
            c.borrow()
                .as_ref()
                .and_then(|v| v.iter().find(|e| e.proof == before).map(|e| e.sha.clone()))
        });
        if let Some(sha) = found {
            dir.verify_file(leaf, &file)?;
            return Ok((before, sha));
        }
    }
    mon_core::observation::file_check();
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        cancel(check)?;
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size = size.checked_add(n as u64).ok_or("検査容量が範囲外です")?;
        if size > before.size {
            return Err("検査中にファイルが拡張されました".into());
        }
        hash.update(&buffer[..n]);
        mon_core::observation::read(n);
    }
    dir.verify_file(leaf, &file)?;
    if size != before.size
        || Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)? != before
    {
        return Err("検査中にファイルが変更されました".into());
    }
    let sha = mon_core::hash::sha256_output_hex(hash.finalize());
    if protected {
        CACHE.with(|c| {
            if let Some(entries) = c.borrow_mut().as_mut() {
                if entries.len() == 64 {
                    entries.pop_front();
                }
                entries.push_back(Entry {
                    proof: before.clone(),
                    sha: sha.clone(),
                    _pin: file,
                });
            }
        });
    }
    Ok((before, sha))
}
fn cancel(check: &impl Fn() -> bool) -> Result<(), String> {
    if check() {
        Err("ファイル検査を停止しました".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// 検査した回数を返す。使い回したときは増えない。
    struct Counter(Cell<u32>);
    impl Counter {
        fn after(&self, db: &Connection) -> u32 {
            unchanged(
                db,
                || "test".into(),
                || {
                    self.0.set(self.0.get() + 1);
                    Ok(())
                },
            )
            .unwrap();
            self.0.get()
        }
    }
    fn store() -> (tempfile::TempDir, Storage) {
        let base = tempfile::tempdir().unwrap();
        let storage = Storage::open(base.path().join("data")).unwrap();
        storage.create_meeting("会議").unwrap();
        (base, storage)
    }
    const WRITE: &str = "UPDATE meetings SET title=title||'x'";

    #[test]
    fn a_check_is_reused_only_until_the_database_changes() {
        let (_base, storage) = store();
        let _scope = DatabaseScope::enter(&storage);
        let db = storage.connection.lock().unwrap();
        let count = Counter(Cell::new(0));
        assert_eq!((count.after(&db), count.after(&db)), (1, 1));
        db.execute_batch(WRITE).unwrap();
        assert_eq!((count.after(&db), count.after(&db)), (2, 2));
        db.execute_batch("CREATE TEMP TABLE reuse_probe(value)")
            .unwrap();
        assert_eq!((count.after(&db), count.after(&db)), (3, 3));
        // DB は排他で開くので、ほかの接続は書き込めない。
        let other = Connection::open(storage.root().join("meetings.sqlite3")).unwrap();
        assert!(other.execute_batch(WRITE).is_err());
        assert_eq!(count.after(&db), 3);
    }

    #[test]
    fn a_transaction_reuses_only_the_committed_state() {
        let (_base, storage) = store();
        let _scope = DatabaseScope::enter(&storage);
        let db = storage.connection.lock().unwrap();
        let count = Counter(Cell::new(0));
        assert_eq!(count.after(&db), 1);
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(count.after(&db), 1);
        db.execute_batch(WRITE).unwrap();
        assert_eq!((count.after(&db), count.after(&db)), (2, 3));
        db.execute_batch("ROLLBACK").unwrap();
        assert_eq!((count.after(&db), count.after(&db)), (4, 4));
    }

    #[test]
    fn a_scope_of_a_connection_also_checks_again_after_a_write_and_a_rollback() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE meetings(title)").unwrap();
        let _scope = DatabaseScope::of(&db);
        let count = Counter(Cell::new(0));
        assert_eq!((count.after(&db), count.after(&db)), (1, 1));
        db.execute_batch("BEGIN; INSERT INTO meetings VALUES('a'); ROLLBACK")
            .unwrap();
        assert_eq!((count.after(&db), count.after(&db)), (2, 2));
    }

    #[test]
    fn a_failure_another_connection_and_the_outside_are_never_reused() {
        let (_base, storage) = store();
        let db = storage.connection.lock().unwrap();
        let count = Counter(Cell::new(0));
        assert_eq!((count.after(&db), count.after(&db)), (1, 2));
        let _scope = DatabaseScope::enter(&storage);
        let failed: Result<(), String> =
            unchanged(&db, || "test".into(), || Err("失敗".to_owned()));
        assert!(failed.is_err());
        assert_eq!((count.after(&db), count.after(&db)), (3, 3));
        let other = Connection::open_in_memory().unwrap();
        assert_eq!((count.after(&other), count.after(&other)), (4, 5));
    }
}
