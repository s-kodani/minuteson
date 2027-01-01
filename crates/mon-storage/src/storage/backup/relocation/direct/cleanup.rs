use super::*;
use std::collections::BTreeSet;

const PLAN: &str = ".mon-source-cleanup.json";
const DB: &str = "meetings.sqlite3";
const WAL: &str = mon_native::layout::DATABASE_WAL;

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
