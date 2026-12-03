use super::*;
use std::collections::BTreeSet;

const PLAN: &str = ".mon-source-cleanup.json";
const DONE: &str = ".mon-source-cleanup-done";
const DB: &str = "meetings.sqlite3";
const WAL: &str = "meetings.sqlite3-wal";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FileToRemove {
    relative: String,
    source: Proof,
    target: Option<Proof>,
    source_hash: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Plan {
    source: PathBuf,
    source_identity: Identity,
    files: Vec<FileToRemove>,
    unregistered: usize,
}

pub(super) fn prepare(
    storage: &Storage,
    inventory: &Inventory,
    target: &mut Destination,
    assets: &[Asset],
    cancelled: &impl Fn() -> bool,
) -> Result<String, String> {
    let source = storage.root();
    let managed: BTreeSet<_> = assets
        .iter()
        .filter(|asset| asset.state == "ready")
        .map(|asset| asset.relative_path.as_str())
        .collect();
    let mut files = Vec::new();
    let mut unregistered = 0;
    for entry in inventory.entries.iter().filter(|e| !e.entry.directory) {
        if managed.contains(entry.entry.relative_path.as_str()) {
            let path = crate::native_fs::join(&target.root, &entry.entry.relative_path);
            let proof = target
                .sealed
                .get(&path)
                .ok_or("削除対象のコピーの実体を確認できません")?;
            files.push(FileToRemove {
                relative: entry.entry.relative_path.clone(),
                source: entry.proof.clone(),
                target: Some(proof.clone()),
                source_hash: None,
            });
        } else {
            unregistered += 1;
        }
    }
    // 登録済みファイルを先に片付け、旧DBとWALを最後に削除する。
    files.push(FileToRemove {
        relative: DB.into(),
        source: inventory.database.clone(),
        target: None,
        source_hash: Some(hash_open_control(
            storage,
            DB,
            &inventory.database,
            cancelled,
        )?),
    });
    if let Some(wal) = &inventory.wal {
        files.push(FileToRemove {
            relative: WAL.into(),
            source: wal.clone(),
            target: None,
            source_hash: Some(hash_open_control(storage, WAL, wal, cancelled)?),
        });
    }
    let plan = Plan {
        source: source.to_owned(),
        source_identity: Identity::read(&directory(source)?)?,
        files,
        unregistered,
    };
    let contents = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    target.write_control(PLAN, &contents)
}

fn hash_open_control(
    storage: &Storage,
    name: &str,
    expected: &Proof,
    cancelled: &impl Fn() -> bool,
) -> Result<String, String> {
    // 稼働中のSQLiteに別のファイルハンドルを開閉するとPOSIXロックが解除される。
    let file = storage.managed_anchor.relocation_control(name)?;
    let mut buffer = relocation_buffer(expected.size);
    let mut hash = Sha256::new();
    let mut position = 0;
    while position < expected.size {
        check(cancelled)?;
        let len = (expected.size - position).min(buffer.len() as u64) as usize;
        crate::native_fs::read_exact_at(file, &mut buffer[..len], position)
            .map_err(|e| e.to_string())?;
        hash.update(&buffer[..len]);
        position += len as u64;
    }
    if Proof::read(&crate::native_fs::metadata(file).map_err(|e| e.to_string())?)? != *expected {
        return Err("削除対象の会議DBが確認中に変わりました".into());
    }
    Ok(mon_core::hash::sha256_output_hex(hash.finalize()))
}

impl Plan {
    fn validate(&self, target: &Path) -> Result<(), String> {
        if !self.source.is_absolute()
            || self.source.starts_with(target)
            || target.starts_with(&self.source)
            || self.files.len() > MAX_ENTRIES + 2
        {
            return Err("コピー元の削除記録の範囲が不正です".into());
        }
        let mut names = BTreeSet::new();
        for file in &self.files {
            relative(&file.relative)?;
            let expected = match file.relative.as_str() {
                DB | WAL => {
                    file.target.is_none() && file.source_hash.as_deref().is_some_and(valid_hash)
                }
                name if name.starts_with("meetings/") || name.starts_with("voices/") => {
                    file.target.is_some() && file.source_hash.is_none()
                }
                _ => false,
            };
            if !expected || !names.insert(&file.relative) {
                return Err("コピー元の削除対象の範囲が不正です".into());
            }
        }
        Ok(())
    }

    fn notice(&self) -> Option<String> {
        (self.unregistered > 0).then(|| {
            format!(
                "所有を確認できないファイルを旧保存先に保持しました: {}",
                self.source.display()
            )
        })
    }

    fn remove(&self, target: &Path, report: &impl Fn(u64, u64)) -> Result<(), String> {
        if Identity::read(&directory(&self.source)?)? != self.source_identity {
            return Err("旧保存先の実体が変わっています".into());
        }
        let lease = mon_native::root_lease::RootLease::acquire(&self.source, false)?;
        // 旧DBが移動後に編集された場合、そこから参照されるファイルも保持する。
        let mut controls = BTreeMap::new();
        for entry in self.files.iter().filter(|file| file.target.is_none()) {
            let path = self.source.join(&entry.relative);
            if let Some(proof) = observe_control(&path, entry)? {
                controls.insert(entry.relative.as_str(), proof);
            }
        }
        let total = self.files.len() as u64;
        report(0, total);
        for (index, entry) in self.files.iter().enumerate() {
            lease.verify(&self.source)?;
            let path = crate::native_fs::join(&self.source, &entry.relative);
            if let Some(expected) = &entry.target {
                let copied = crate::native_fs::join(&target, &entry.relative);
                directory(copied.parent().ok_or("移動先の親を確認できません")?)?;
                let actual =
                    crate::native_fs::symlink_metadata(&copied).map_err(|e| e.to_string())?;
                if &Proof::read(&actual)? != expected {
                    return Err("移動後のファイルが変わっています".into());
                }
            }
            let expected = if entry.target.is_some() {
                &entry.source
            } else if let Some(expected) = controls.get(entry.relative.as_str()) {
                expected
            } else {
                // 前回の実行で削除済みのファイルを再採用しない。
                report(index as u64 + 1, total);
                continue;
            };
            if let Some(metadata) = source_metadata(&path, expected)? {
                let parent = path.parent().ok_or("旧保存先の親を確認できません")?;
                directory(parent)?;
                remove_file(&path, &metadata, expected)?;
                crate::native_fs::sync_directory(parent)?;
            }
            report(index as u64 + 1, total);
        }
        Ok(())
    }
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn observe_control(path: &Path, entry: &FileToRemove) -> Result<Option<Proof>, String> {
    let metadata = match crate::native_fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Err("削除対象の会議DBが通常ファイルではありません".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let before = Proof::read(&metadata)?;
    // WindowsではSQLiteの終了後に更新時刻が確定する。実体とサイズを固定し、
    // コピー時に固定したSHAと照合してから、削除直前の実体を再確認する。
    if before.identity != entry.source.identity
        || before.links != entry.source.links
        || before.mode != entry.source.mode
        || before.size != entry.source.size
        || Some(relocation_digest(path, &|| false)?.1.as_str()) != entry.source_hash.as_deref()
    {
        return Err(format!(
            "コピー元の会議DBの実体・内容が変わっています: {}",
            path.display()
        ));
    }
    source_metadata(path, &before)?;
    Ok(Some(before))
}

fn source_metadata(path: &Path, expected: &Proof) -> Result<Option<Metadata>, String> {
    match crate::native_fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() || &Proof::read(&metadata)? != expected {
                return Err(format!(
                    "コピー元の実体・内容が変わっています: {}",
                    path.display()
                ));
            }
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(windows)]
fn remove_file(path: &Path, _: &Metadata, expected: &Proof) -> Result<(), String> {
    let native = crate::windows_files::Identity::at(path)?;
    crate::windows_files::remove_owned_checked(path, &native, false, |file| {
        let actual = crate::native_fs::metadata(file).map_err(|e| e.to_string())?;
        if &Proof::read(&actual)? != expected {
            return Err("削除直前にコピー元が変わりました".into());
        }
        Ok(())
    })
}

#[cfg(unix)]
fn remove_file(path: &Path, metadata: &Metadata, _: &Proof) -> Result<(), String> {
    crate::native_fs::remove_owned(path, metadata).map_err(|e| e.to_string())
}

pub(crate) fn run(
    target: &Path,
    expected: &str,
    report: &impl Fn(u64, u64),
) -> Result<Option<String>, String> {
    let bytes = load_control(target, PLAN, expected)?;
    let plan: Plan = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    plan.validate(target)?;
    let done = target.join(DONE);
    match crate::native_fs::symlink_metadata(&done) {
        Ok(_) => {
            load_control(target, DONE, &digest(expected.as_bytes()))?;
            return Ok(plan.notice());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    plan.remove(target, report).map_err(|error| {
        format!(
            "コピー元の削除を完了できませんでした。次回起動時に再確認します。旧保存先 {}: {error}",
            plan.source.display()
        )
    })?;
    let temporary = target.join(format!(".mon-source-cleanup-{}.tmp", uuid::Uuid::new_v4()));
    let mut marker = private_file(&temporary)?;
    marker
        .write_all(expected.as_bytes())
        .map_err(|e| e.to_string())?;
    seal_written_file(&temporary, marker)?;
    mon_native::root_lease::files::rename(&temporary, &done, false)?;
    Ok(plan.notice())
}
