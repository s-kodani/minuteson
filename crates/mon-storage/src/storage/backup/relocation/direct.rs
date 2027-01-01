use super::*;
use crate::storage::deletion::startup;
#[cfg(any(test, feature = "test-support"))]
use crate::storage::RECORDING_REBINDING_PENDING_SQL;
#[cfg(any(test, feature = "test-support"))]
use mon_core::observation;
#[cfg(any(test, feature = "test-support"))]
mod cleanup;

#[cfg(any(test, feature = "test-support"))]
#[derive(PartialEq, Eq)]
pub struct Inventory {
    entries: Vec<Observed>,
    database: Proof,
    wal: Option<Proof>,
    generation: (u64, i64),
    pub meetings: usize,
    pub files: usize,
    pub bytes: u64,
}

#[cfg(any(test, feature = "test-support"))]
fn generation(db: &Connection) -> Result<(u64, i64), String> {
    let external_changes = db
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    Ok((db.total_changes(), external_changes))
}

#[cfg(any(test, feature = "test-support"))]
fn wal_proof(root: &Path) -> Result<Option<Proof>, String> {
    let path = root.join(mon_native::layout::DATABASE_WAL);
    match crate::native_fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && metadata.nlink() == 1 => {
            Proof::read(&metadata).map(Some)
        }
        Ok(_) => Err("会議DBのWALが単独の通常ファイルではありません".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Storage {
    pub fn relocation_inventory(&self, cancelled: &impl Fn() -> bool) -> Result<Inventory, String> {
        self.managed_anchor.verify()?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let database = database_proof(&self.root.join("meetings.sqlite3"))?;
        let wal = wal_proof(&self.root)?;
        let generation = generation(&db)?;
        let (meetings, database_bytes): (i64, i64) = db
            .query_row(
                "SELECT (SELECT count(*) FROM meetings), page_count * page_size
                 FROM pragma_page_count(), pragma_page_size()",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let meetings = usize::try_from(meetings).map_err(|_| "会議件数が範囲外です")?;
        let database_bytes = u64::try_from(database_bytes).map_err(|_| "DB容量が範囲外です")?;
        drop(db);
        let entries = inventory(&self.root, false, cancelled)?;
        let files = entries.iter().filter(|n| !n.entry.directory).count() + 1;
        let bytes = entries.iter().try_fold(database_bytes, |total, n| {
            total
                .checked_add(n.entry.size)
                .ok_or("移動容量が範囲外です")
        })?;
        let inventory = Inventory {
            entries,
            database,
            wal,
            generation,
            meetings,
            files,
            bytes,
        };
        inventory.verify_database(self)?;
        self.managed_anchor.verify()?;
        Ok(inventory)
    }

    pub fn begin_direct_copy(
        &self,
        inventory: &Inventory,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DirectCopy<'_>, String> {
        check(cancelled)?;
        let maintenance = self.enter_backup_maintenance(false)?;
        let current = self.relocation_inventory(cancelled)?;
        if &current != inventory {
            return Err("確認後に会議・編集・音声が変更されています。再確認してください".into());
        }
        let scratch = self
            .scratch
            .as_ref()
            .ok_or("旧保存先の一時領域を確認できません")?;
        scratch.require_no_attention()?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        for sql in [
            RECORDING_REBINDING_PENDING_SQL,
            "SELECT EXISTS(SELECT 1 FROM restore_batches WHERE state='prepared')
              OR EXISTS(SELECT 1 FROM maintenance_operations WHERE kind='restore_addition' AND state NOT IN ('completed','recovered'))
              OR EXISTS(SELECT 1 FROM voice_audio_operations)
              OR EXISTS(SELECT 1 FROM audio_imports WHERE state NOT IN ('ready','cancelled','failed'))
              OR EXISTS(SELECT 1 FROM audio_imports i JOIN audio_import_commits c ON c.import_id=i.id WHERE i.state='failed' AND i.error_code='interrupted')
              OR EXISTS(SELECT 1 FROM recording_sessions r JOIN meetings m ON m.id=r.meeting_id
                        WHERE r.state='saved' AND m.source_type='recording' AND m.lifecycle='recorded'
                        AND NOT EXISTS(SELECT 1 FROM meeting_audio_commits WHERE meeting_id=m.id)
                        AND NOT EXISTS(SELECT 1 FROM restore_provenance WHERE meeting_id=m.id AND domain='meetings' AND entity_key=m.id))
              OR EXISTS(SELECT 1 FROM meeting_audio_commits WHERE phase NOT IN ('cleaned'))",
        ] {
            if db.query_row(sql, [], |r| r.get::<_, bool>(0)).map_err(|e| e.to_string())? {
                return Err("録音・取り込み・復元に未完了の処理があります。旧保存先で確認してください".into());
            }
        }
        Ok(DirectCopy {
            maintenance,
            current,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Inventory {
    fn verify_database(&self, storage: &Storage) -> Result<(), String> {
        let db = storage
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        if generation(&db)? != self.generation
            || database_proof(&storage.root.join("meetings.sqlite3"))? != self.database
            || wal_proof(&storage.root)? != self.wal
        {
            return Err("会議DBが確認中に変更されています。再確認してください".into());
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
pub struct DirectCopy<'a> {
    maintenance: Maintenance<'a>,
    current: Inventory,
}

#[cfg(any(test, feature = "test-support"))]
impl DirectCopy<'_> {
    pub fn copy(
        &mut self,
        target: &mut Destination,
        delete_source: bool,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Result<(Option<String>, Option<String>), String> {
        let storage = self.maintenance.storage;
        let database = target.root.join("meetings.sqlite3");
        progress("copying");
        observation::stage("relocation_copy", None, "bytes");
        snapshot_database_at(storage, &database, cancelled, |path, file| {
            target.record_file(path, file)
        })?;
        let database_proof = target.file_proof(&database)?;
        target
            .sealed
            .insert(database.clone(), database_proof.clone());
        let bytes = self.current.entries.iter().map(|n| n.entry.size).sum();
        observation::stage("relocation_copy", Some(bytes), "bytes");
        let mut written = Vec::new();
        for node in &mut self.current.entries {
            check(cancelled)?;
            let output = crate::native_fs::join(&target.root, &node.entry.relative_path);
            target.guard_parent(&output)?;
            if node.entry.directory {
                target.create_directory(&output)?;
            } else {
                let (sha, proof) = copy_file_to(
                    &crate::native_fs::join(&storage.root, &node.entry.relative_path),
                    &output,
                    node,
                    cancelled,
                    |path, file| target.record_file(path, file),
                )?;
                node.entry.hash = Some(sha);
                target.sealed.insert(output.clone(), proof);
                written.push(output);
            }
        }
        for node in self
            .current
            .entries
            .iter()
            .rev()
            .filter(|n| n.entry.directory)
        {
            let path = crate::native_fs::join(&target.root, &node.entry.relative_path);
            target.guard_directory(&path)?;
            crate::native_fs::sync_directory(&path)?;
        }
        progress("verifying");
        observation::stage("relocation_verify_target", Some(bytes), "bytes");
        let mut checked = 0;
        for (path, source) in written
            .into_iter()
            .zip(self.current.entries.iter().filter(|n| !n.entry.directory))
        {
            let (proof, size, sha) = inspect_file(&path, cancelled)?;
            if target.sealed.get(&path) != Some(&proof)
                || size != source.entry.size
                || source.entry.hash.as_deref() != Some(&sha)
            {
                return Err("移動先のファイルがコピーした内容と一致しません".into());
            }
            checked += size;
            observation::report("relocation_verify_target", checked, bytes, "bytes");
        }
        let mut db = read_only(&database)?;
        validate_database(&mut db, cancelled)?;
        let assets = assets(&db, &self.current.entries)?;
        let archive = startup::archive_terminal_receipts(&db)?;
        drop(db);
        if database_proof != target.file_proof(&database)? {
            return Err("移動先の会議DBが変更されています".into());
        }
        let archive_hash = if archive.is_empty() {
            None
        } else {
            let contents = serde_json::to_vec(&archive).map_err(|e| e.to_string())?;
            if contents.len() > MAX_MANIFEST {
                return Err("削除履歴が移動の容量上限を超えています".into());
            }
            Some(target.write_control(ARCHIVE_NAME, &contents)?)
        };
        let cleanup_hash = if delete_source {
            Some(cleanup::prepare(
                storage,
                &self.current,
                target,
                &assets,
                cancelled,
            )?)
        } else {
            None
        };
        target.verify_tree(cancelled)?;
        crate::native_fs::sync_directory(&target.root)?;
        Ok((archive_hash, cleanup_hash))
    }

    pub fn retire(&self, delete_source: bool, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        let storage = self.maintenance.storage;
        storage.managed_anchor.verify()?;
        let source = inventory(&storage.root, false, cancelled)?;
        if source.len() != self.current.entries.len()
            || source
                .iter()
                .zip(&self.current.entries)
                .any(|(now, expected)| {
                    now.proof != expected.proof
                        || now.entry.relative_path != expected.entry.relative_path
                })
        {
            return Err("移動元のファイルがコピー中に変更されています。再確認してください".into());
        }
        self.current.verify_database(storage)?;
        self.maintenance.retire(cancelled)?;
        if delete_source {
            // 終了時のチェックポイントで削除対象のDB実体・内容が変わらないようにする。
            storage.keep_sqlite_controls_on_close(true)?;
        }
        Ok(())
    }
}

const ARCHIVE_NAME: &str = ".mon-move-deletion-history.json";

fn load_control(root: &Path, name: &str, expected: &str) -> Result<Vec<u8>, String> {
    let path = root.join(name);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let metadata = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > MAX_MANIFEST as u64 {
        return Err("移動記録の形式または容量が不正です".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_MANIFEST || digest(&bytes) != expected {
        return Err("移動記録が切替時の記録と一致しません".into());
    }
    Ok(bytes)
}

pub(in crate::storage) fn load_archive(
    root: &Path,
    expected: &str,
) -> Result<startup::ArchivedReceipts, String> {
    let bytes = load_control(root, ARCHIVE_NAME, expected)?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

#[cfg(any(test, feature = "test-support"))]
pub struct Destination {
    root: PathBuf,
    owned: BTreeMap<PathBuf, Metadata>,
    sealed: BTreeMap<PathBuf, Proof>,
    #[cfg(windows)]
    pins: Vec<File>,
}

#[cfg(any(test, feature = "test-support"))]
impl Destination {
    fn write_control(&mut self, name: &str, contents: &[u8]) -> Result<String, String> {
        if contents.len() > MAX_MANIFEST {
            return Err("移動記録が容量上限を超えています".into());
        }
        let path = self.root.join(name);
        let mut file = private_file(&path)?;
        self.record_file(&path, &file)?;
        file.write_all(contents).map_err(|e| e.to_string())?;
        let proof = seal_written_file(&path, file)?;
        self.sealed.insert(path, proof);
        Ok(digest(contents))
    }
    pub fn bind(root: &Path, metadata: Metadata) -> Result<Self, String> {
        let target = Self {
            root: root.into(),
            owned: BTreeMap::from([(root.into(), metadata)]),
            sealed: BTreeMap::new(),
            #[cfg(windows)]
            pins: vec![crate::windows_files::directory(root)?],
        };
        target.guard_directory(root)?;
        if std::fs::read_dir(root)
            .map_err(|e| e.to_string())?
            .next()
            .is_some()
        {
            return Err("新しい保存先が空ではありません。既存物を保持します".into());
        }
        Ok(target)
    }

    fn owns(&self, path: &Path, actual: &Metadata) -> Result<(), String> {
        let expected = self
            .owned
            .get(path)
            .ok_or("保存先に未確認のファイルがあります")?;
        if Identity::read(actual)? != Identity::read(expected)?
            || actual.is_dir() != expected.is_dir()
            || (!actual.is_dir() && (!actual.is_file() || actual.nlink() != 1))
        {
            return Err("移動先のファイルの実体が変更されています".into());
        }
        Ok(())
    }

    fn guard_directory(&self, path: &Path) -> Result<(), String> {
        for ancestor in path.ancestors().take_while(|p| p.starts_with(&self.root)) {
            self.owns(ancestor, &directory(ancestor)?)?;
        }
        Ok(())
    }

    fn guard_parent(&self, path: &Path) -> Result<(), String> {
        self.guard_directory(path.parent().ok_or("移動先の親がありません")?)
    }

    fn record_file(&mut self, path: &Path, file: &File) -> Result<(), String> {
        self.owned.insert(
            path.into(),
            crate::native_fs::metadata(file).map_err(|e| e.to_string())?,
        );
        self.file_proof(path).map(|_| ())
    }

    fn file_proof(&self, path: &Path) -> Result<Proof, String> {
        self.guard_parent(path)?;
        let metadata = crate::native_fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        self.owns(path, &metadata)?;
        Proof::read(&metadata)
    }

    fn create_directory(&mut self, path: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .map_err(|e| e.to_string())?;
        }
        #[cfg(windows)]
        std::fs::create_dir(path).map_err(|e| e.to_string())?;
        self.owned.insert(path.into(), directory(path)?);
        #[cfg(windows)]
        self.pins.push(crate::windows_files::directory(path)?);
        Ok(())
    }

    pub fn verify_tree(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        let mut pending = vec![self.root.clone()];
        let mut found = 0;
        while let Some(path) = pending.pop() {
            check(cancelled)?;
            let metadata = crate::native_fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            self.owns(&path, &metadata)?;
            if let Some(expected) = self.sealed.get(&path) {
                if &Proof::read(&metadata)? != expected {
                    return Err("移動先のファイルが検証後に変更されています".into());
                }
            }
            found += 1;
            if metadata.is_dir() {
                for child in std::fs::read_dir(path).map_err(|e| e.to_string())? {
                    pending.push(child.map_err(|e| e.to_string())?.path());
                }
            }
        }
        if found != self.owned.len() {
            return Err("移動先のファイルの件数が一致しません".into());
        }
        Ok(())
    }

    // `mut` は Windows の self.pins.clear() が要る。それ以外の OS では不要。
    #[cfg_attr(not(windows), allow(unused_mut))]
    pub fn discard(mut self) -> Result<(), String> {
        self.verify_tree(&|| false)?;
        #[cfg(windows)]
        self.pins.clear();
        for (path, metadata) in self.owned.iter().rev() {
            if path != &self.root {
                let parent = path.parent().ok_or("移動先の親がありません")?;
                for ancestor in parent.ancestors().take_while(|p| p.starts_with(&self.root)) {
                    self.owns(ancestor, &directory(ancestor)?)?;
                }
            }
            crate::native_fs::remove_owned(path, metadata).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
