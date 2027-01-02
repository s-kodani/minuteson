//! Durable restore intent and bounded, inode-owned startup cleanup. No bodies.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_PATHS: usize = 200_000;
#[cfg(any(target_os = "macos", windows))]
pub(in crate::storage::backup) mod relocation;
fn load_effective(root: &Path, db: &Connection, id: &str) -> Result<Saved, String> {
    let saved = load(db, id)?;
    #[cfg(any(target_os = "macos", windows))]
    return relocation::effective(root, db, id, saved);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = root;
        Ok(saved)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    device: u64,
    inode: u64,
    birth_seconds: u64,
    birth_nanos: u32,
}
impl Identity {
    fn read(metadata: &Metadata) -> Result<Self, String> {
        #[cfg(any(unix, windows))]
        {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            let birth = metadata
                .created()
                .map_err(|e| e.to_string())?
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?;
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                birth_seconds: birth.as_secs(),
                birth_nanos: birth.subsec_nanos(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = metadata;
            Err("Windowsの復元回収は未検証です".into())
        }
    }
    fn same_persistent(&self, current: &Self) -> bool {
        mon_native::identity::matches_persistent_identity(
            (
                self.device,
                self.inode,
                (self.birth_seconds, self.birth_nanos),
            ),
            (
                current.device,
                current.inode,
                (current.birth_seconds, current.birth_nanos),
            ),
            cfg!(target_os = "macos"),
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    path: String,
    kind: String,
    size: Option<i64>,
    hash: Option<String>,
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    batch: String,
    archive: String,
    archive_fingerprint: String,
    mapping_hash: String,
    mapping_count: i64,
    root: Identity,
    path_count: usize,
    paths_hash: String,
}
struct Saved {
    manifest: Manifest,
    state: String,
    targets: BTreeMap<String, (Target, Option<Identity>)>,
}
pub(super) struct Journal<'a> {
    db: &'a Connection,
    root: PathBuf,
    id: String,
    recorded_root: Identity,
    root_identity: Identity,
}
fn hash(text: &[u8]) -> String {
    mon_core::hash::sha256_hex(text)
}
fn uuid(text: &str) -> bool {
    Uuid::parse_str(text).is_ok_and(|id| id.to_string() == text)
}
fn directory(path: &Path) -> Result<(), String> {
    if !crate::native_fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .is_dir()
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("復元回収の親フォルダーが変更されています".into());
    }
    Ok(())
}
fn sync(path: &Path) -> Result<(), String> {
    #[cfg(test)]
    counted::add(&counted::DIRECTORY_SYNCS);
    crate::native_fs::sync_directory(path)
}
fn target_hash(targets: &[Target]) -> Result<String, String> {
    let mut hash = Sha256::new();
    for target in targets {
        hash.update(serde_json::to_vec(target).map_err(|e| e.to_string())?);
        hash.update(b"\n");
    }
    Ok(mon_core::hash::sha256_output_hex(hash.finalize()))
}
fn targets(sealed: &SealedWorkspace) -> Result<Vec<Target>, String> {
    let mut targets = vec![Target {
        path: "meetings".into(),
        kind: "shared_directory".into(),
        size: None,
        hash: None,
    }];
    for meeting in read_meetings(sealed.connection())? {
        for path in [
            format!("meetings/{}", meeting.id),
            format!("meetings/{}/restored", meeting.id),
        ] {
            targets.push(Target {
                path,
                kind: "directory".into(),
                size: None,
                hash: None,
            });
        }
    }
    let mut query=sealed.connection().prepare("SELECT relative_path,size_bytes,content_hash FROM file_assets WHERE state='ready' ORDER BY relative_path").map_err(|e|e.to_string())?;
    let mut rows = query.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        if targets.len() >= MAX_PATHS {
            return Err("復元回収対象が安全上限を超えています".into());
        }
        targets.push(Target {
            path: row.get(0).map_err(|e| e.to_string())?,
            kind: "file".into(),
            size: Some(row.get(1).map_err(|e| e.to_string())?),
            hash: Some(row.get(2).map_err(|e| e.to_string())?),
        });
    }
    let clips = crate::storage::voice::audio::assets(sealed.connection())?;
    if !clips.is_empty() {
        targets.push(Target {
            path: "voices".into(),
            kind: "shared_directory".into(),
            size: None,
            hash: None,
        });
        let people: std::collections::BTreeSet<_> = clips
            .iter()
            .map(|a| a.relative_path.split('/').nth(1).unwrap().to_owned())
            .collect();
        for p in people {
            targets.push(Target {
                path: format!("voices/{p}"),
                kind: "directory".into(),
                size: None,
                hash: None,
            });
        }
        for a in clips {
            targets.push(Target {
                path: a.relative_path,
                kind: "file".into(),
                size: Some(a.size_bytes),
                hash: Some(a.content_hash),
            });
        }
    }
    if targets.len() > MAX_PATHS {
        return Err("復元回収対象が安全上限を超えています".into());
    }
    targets.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(targets)
}
fn check_target(db: &Connection, batch: &str, target: &Target) -> Result<(), String> {
    let parts: Vec<_> = target.path.split('/').collect();
    if target.kind == "shared_directory"
        && (parts == ["meetings"] || parts == ["voices"])
        && target.size.is_none()
        && target.hash.is_none()
    {
        return Ok(());
    }
    if parts.first() == Some(&"voices") && parts.len() >= 2 && uuid(parts[1]) {
        let mapped:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM restore_identity_maps WHERE batch_id=?1 AND domain='voice_people' AND source_scope='' AND target_key=?2)",params![batch,parts[1]],|r|r.get(0)).map_err(|e|e.to_string())?;
        if !mapped {
            return Err("復元登録音声の人物がバッチに属していません".into());
        }
        if parts.len() == 2
            && target.kind == "directory"
            && target.size.is_none()
            && target.hash.is_none()
        {
            return Ok(());
        }
        if parts.len() == 3
            && target.kind == "file"
            && target.size.is_some_and(|n| n >= 44)
            && target.hash.as_deref().is_some_and(portable::valid_hash)
        {
            let id = parts[2]
                .strip_suffix(".wav")
                .ok_or("復元登録音声の拡張子が不正です")?;
            let mapped:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM restore_identity_maps WHERE batch_id=?1 AND domain='voice_samples' AND source_scope='' AND target_key=?2)",params![batch,id],|r|r.get(0)).map_err(|e|e.to_string())?;
            if uuid(id) && mapped {
                return Ok(());
            }
        }
        return Err("復元登録音声の回収パスが不正です".into());
    }
    if parts.first() != Some(&"meetings") || parts.len() < 2 || !uuid(parts[1]) {
        return Err("復元回収対象パスが不正です".into());
    }
    let meeting = parts[1];
    let mapped:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM restore_identity_maps WHERE batch_id=?1 AND domain='meetings' AND source_scope='' AND target_key=?2)",params![batch,meeting],|r|r.get(0)).map_err(|e|e.to_string())?;
    if !mapped {
        return Err("復元回収対象がバッチの会議に属していません".into());
    }
    match (target.kind.as_str(), parts.as_slice()) {
        ("directory", [_, _]) | ("directory", [_, _, "restored"])
            if target.size.is_none() && target.hash.is_none() =>
        {
            Ok(())
        }
        ("file", [_, _, "restored", file])
            if uuid(file)
                && target.size.is_some_and(|n| n >= 0)
                && target.hash.as_deref().is_some_and(portable::valid_hash) =>
        {
            let mapped:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM restore_identity_maps a JOIN restore_identity_maps m ON m.batch_id=a.batch_id AND m.domain='meetings' AND m.source_scope='' AND m.source_key=a.source_scope WHERE a.batch_id=?1 AND a.domain='file_assets' AND a.target_key=?2 AND m.target_key=?3)",params![batch,file,meeting],|r|r.get(0)).map_err(|e|e.to_string())?;
            if mapped {
                Ok(())
            } else {
                Err("復元回収ファイルの所属が不正です".into())
            }
        }
        _ => Err("復元回収対象の形式が不正です".into()),
    }
}
fn load(db: &Connection, id: &str) -> Result<Saved, String> {
    let (batch,json,proof,state):(String,String,String,String)=db.query_row("SELECT restore_batch_id,target_manifest_json,target_hash,state FROM maintenance_operations WHERE id=?1 AND kind='restore_addition'",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|e|e.to_string())?;
    if !uuid(id) || json.len() > 65536 || hash(json.as_bytes()) != proof {
        return Err("復元回収manifestが変更されています".into());
    }
    let manifest: Manifest = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    if manifest.schema_version != 1
        || manifest.batch != batch
        || !uuid(&batch)
        || !uuid(&manifest.archive)
        || manifest.mapping_count < 0
        || manifest.path_count > MAX_PATHS
        || manifest.root.birth_nanos >= 1_000_000_000
        || !portable::valid_hash(&manifest.paths_hash)
    {
        return Err("復元回収manifest形式が不正です".into());
    }
    let (archive,fingerprint,mapping,count):(String,String,String,i64)=db.query_row("SELECT archive_id,archive_fingerprint,mapping_hash,mapping_count FROM restore_batches WHERE batch_id=?1",params![batch],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|e|e.to_string())?;
    if (archive, fingerprint, mapping, count)
        != (
            manifest.archive.clone(),
            manifest.archive_fingerprint.clone(),
            manifest.mapping_hash.clone(),
            manifest.mapping_count,
        )
    {
        return Err("復元回収のバッチ証拠が一致しません".into());
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM maintenance_paths WHERE operation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if count < 0 || count as usize != manifest.path_count {
        return Err("復元回収対象が欠損しています".into());
    }
    let mut targets = BTreeMap::new();
    let mut query=db.prepare("SELECT relative_path,kind,size_bytes,content_hash,identity_json,identity_hash FROM maintenance_paths WHERE operation_id=?1 ORDER BY relative_path").map_err(|e|e.to_string())?;
    let mut rows = query.query(params![id]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let target = Target {
            path: row.get(0).map_err(|e| e.to_string())?,
            kind: row.get(1).map_err(|e| e.to_string())?,
            size: row.get(2).map_err(|e| e.to_string())?,
            hash: row.get(3).map_err(|e| e.to_string())?,
        };
        check_target(db, &batch, &target)?;
        let identity_json: Option<String> = row.get(4).map_err(|e| e.to_string())?;
        let identity_hash: Option<String> = row.get(5).map_err(|e| e.to_string())?;
        let identity = match (identity_json, identity_hash) {
            (None, None) => None,
            (Some(json), Some(proof)) if json.len() <= 1024 && hash(json.as_bytes()) == proof => {
                let value: Identity = serde_json::from_str(&json).map_err(|e| e.to_string())?;
                if value.birth_nanos >= 1_000_000_000 {
                    return Err("復元回収の実体識別子が不正です".into());
                }
                Some(value)
            }
            _ => return Err("復元回収の実体記録が変更されています".into()),
        };
        targets.insert(target.path.clone(), (target, identity));
    }
    if target_hash(&targets.values().map(|(t, _)| t.clone()).collect::<Vec<_>>())?
        != manifest.paths_hash
    {
        return Err("復元回収対象のSHAが一致しません".into());
    }
    Ok(Saved {
        manifest,
        state,
        targets,
    })
}
impl<'a> Journal<'a> {
    pub(super) fn begin(
        db: &'a Connection,
        root: &Path,
        sealed: &SealedWorkspace,
        ids: &RestoreIds<'_>,
    ) -> Result<Self, String> {
        if !db.is_autocommit() {
            return Err("復元回収記録は公開トランザクション前に保存してください".into());
        }
        directory(root)?;
        let paths = targets(sealed)?;
        let (fingerprint, mapping_hash, mapping_count) = BatchPlan::new(ids, &|| false)?.proof();
        let manifest = Manifest {
            schema_version: 1,
            batch: ids.batch_id.clone(),
            archive: ids.archive_id.clone(),
            archive_fingerprint: fingerprint,
            mapping_hash,
            mapping_count,
            root: Identity::read(
                &crate::native_fs::symlink_metadata(root).map_err(|e| e.to_string())?,
            )?,
            path_count: paths.len(),
            paths_hash: target_hash(&paths)?,
        };
        let old: Option<String> = db
            .query_row(
                "SELECT id FROM maintenance_operations WHERE restore_batch_id=?1",
                params![ids.batch_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let (id, recorded_root) = if let Some(id) = old {
            recover_one(root, db, &id, None)?;
            let mut saved = load_effective(root, db, &id)?;
            if !saved.manifest.root.same_persistent(&manifest.root) {
                return Err("復元再開の保存先証拠が一致しません".into());
            }
            require_directory(root, &manifest.root)?;
            let recorded_root = std::mem::replace(&mut saved.manifest.root, manifest.root.clone());
            if saved.state != "recovered" || saved.manifest != manifest {
                return Err("前回の復元追加物の確認・回収が必要です".into());
            }
            #[cfg(any(target_os = "macos", windows))]
            relocation::start_local_scope(root, db, &id, &manifest.root)?;
            (id, recorded_root)
        } else {
            let id = Uuid::new_v4().to_string();
            let json = serde_json::to_string(&manifest).map_err(|e| e.to_string())?;
            let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            let now = now_ms()?;
            tx.execute("INSERT INTO maintenance_operations(id,kind,state,restore_batch_id,target_manifest_json,target_hash,progress_json,created_at,updated_at) VALUES(?1,'restore_addition','prepared',?2,?3,?4,'{\"owned\":0}',?5,?5)",params![id,ids.batch_id,json,hash(json.as_bytes()),now]).map_err(|e|e.to_string())?;
            for target in &paths {
                check_target(&tx, &ids.batch_id, target)?;
                tx.execute("INSERT INTO maintenance_paths(operation_id,relative_path,kind,size_bytes,content_hash) VALUES(?1,?2,?3,?4,?5)",params![id,target.path,target.kind,target.size,target.hash]).map_err(|e|e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            (id, manifest.root.clone())
        };
        db.execute("UPDATE maintenance_operations SET state='installing',error_code=NULL,updated_at=?1 WHERE id=?2 AND state IN ('prepared','recovered')",params![now_ms()?,id]).map_err(|e|e.to_string())?;
        Ok(Self {
            db,
            root: root.into(),
            id,
            recorded_root,
            root_identity: manifest.root,
        })
    }
    /// フォルダーは作るまで実体が決まらないので、作るたびに記録する。
    pub(super) fn record(&self, path: &Path, metadata: &Metadata) -> Result<(), String> {
        self.record_all([(path, metadata)])
    }
    /// 置く前に実体が決まっているファイルを、1回の確定でまとめて記録する。
    ///
    /// フォルダーの同期は待たない。記録だけが残って実体が置き先に無い状態は、
    /// 回収で「無い」と扱う。逆の、置いたのに記録が無い状態は作らない。
    pub(super) fn record_all<'p>(
        &self,
        entries: impl IntoIterator<Item = (&'p Path, &'p Metadata)>,
    ) -> Result<(), String> {
        if !self.db.is_autocommit() {
            return Err("復元実体の記録は公開前に確定してください".into());
        }
        let mut identities = Vec::new();
        for (path, metadata) in entries {
            let relative = path
                .strip_prefix(&self.root)
                .map_err(|_| "復元実体は保存先外です")?
                .to_str()
                .ok_or("復元実体パスが不正です")?
                .replace('\\', "/");
            if relative == "meetings" || relative == "voices" {
                continue;
            } // Shared parent is never removed.
            let json =
                serde_json::to_string(&Identity::read(metadata)?).map_err(|e| e.to_string())?;
            identities.push((relative, json));
        }
        if identities.is_empty() {
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(self.db, TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        {
            let mut update = tx.prepare("UPDATE maintenance_paths SET identity_json=?1,identity_hash=?2 WHERE operation_id=?3 AND relative_path=?4 AND identity_json IS NULL").map_err(|e| e.to_string())?;
            for (relative, json) in &identities {
                if update
                    .execute(params![json, hash(json.as_bytes()), self.id, relative])
                    .map_err(|e| e.to_string())?
                    != 1
                {
                    return Err("復元実体の予約がありません".into());
                }
            }
        }
        tx.execute("UPDATE maintenance_operations SET progress_json=json_object('owned',json_extract(progress_json,'$.owned')+?2),updated_at=?3 WHERE id=?1",params![self.id,identities.len() as i64,now_ms()?]).map_err(|e|e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }
    /// このバッチをまだ公開していないと確かめられる。確かめられなければ `false`。
    pub(super) fn unpublished(&self) -> bool {
        self.db.is_autocommit()
            && self
                .db
                .query_row(
                    "SELECT b.state='prepared' FROM maintenance_operations o JOIN restore_batches b ON b.batch_id=o.restore_batch_id WHERE o.id=?1",
                    params![self.id],
                    |r| r.get(0),
                )
                .unwrap_or(false)
    }
    pub(super) fn completed(&self, db: &Connection) -> Result<(), String> {
        if db.execute("UPDATE maintenance_operations SET state='completed',error_code=NULL,updated_at=?1 WHERE id=?2 AND state='installing'",params![now_ms()?,self.id]).map_err(|e|e.to_string())?!=1 {return Err("復元回収記録の同時確定に失敗しました".into());}
        Ok(())
    }
    pub(super) fn recover(&self) -> Result<(), String> {
        recover_one(
            &self.root,
            self.db,
            &self.id,
            Some((&self.recorded_root, &self.root_identity)),
        )
    }
}
fn attention(db: &Connection, id: &str, code: &str) -> Result<(), String> {
    db.execute("UPDATE maintenance_operations SET state='attention',error_code=?1,updated_at=?2 WHERE id=?3 AND state!='completed'",params![code,now_ms()?,id]).map_err(|e|e.to_string())?;
    Ok(())
}
fn require_directory(path: &Path, admitted: &Identity) -> Result<(), String> {
    directory(path)?;
    let current =
        Identity::read(&crate::native_fs::symlink_metadata(path).map_err(|e| e.to_string())?)?;
    #[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
    let current = {
        let mut current = current;
        crate::storage::test_support::relocation_identity::perturb(
            "restore-live",
            &mut current.device,
            &mut current.inode,
        );
        current
    };
    if current != *admitted {
        return Err("復元回収の親実体が変更されています".into());
    }
    Ok(())
}

fn parents(
    root: &Path,
    root_identity: &Identity,
    target: &str,
    admitted: &BTreeMap<&str, Option<Metadata>>,
) -> Result<(), String> {
    require_directory(root, root_identity)?;
    for (end, _) in target.match_indices('/') {
        let relative = &target[..end];
        let parent = admitted
            .get(relative)
            .and_then(Option::as_ref)
            .ok_or("復元回収の親実体が変更されています")?;
        require_directory(&root.join(relative), &Identity::read(parent)?)?;
    }
    Ok(())
}

fn admit_targets<'a>(
    root: &Path,
    saved: &'a Saved,
    resume: bool,
) -> BTreeMap<&'a str, Option<Metadata>> {
    let mut admitted = BTreeMap::new();
    for (path, (target, identity)) in &saved.targets {
        // 親を先に受付け、未確認の親やリンクをたどらない。
        if let Some((parent, _)) = path.rsplit_once('/') {
            match admitted.get(parent) {
                Some(Some(_)) => {}
                Some(None) => {
                    admitted.insert(path.as_str(), None);
                    continue;
                }
                None => continue,
            }
        }
        let full = root.join(path);
        let metadata = match crate::native_fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                admitted.insert(path.as_str(), None);
                continue;
            }
            Err(_) => continue,
        };
        if (target.kind == "file" && !metadata.is_file())
            || (target.kind != "file" && !metadata.is_dir())
            || full.canonicalize().ok().as_ref() != Some(&full)
        {
            continue;
        }
        if target.kind == "shared_directory"
            || identity.as_ref().is_some_and(|identity| {
                Identity::read(&metadata).is_ok_and(|current| {
                    if resume {
                        identity.same_persistent(&current)
                    } else {
                        identity == &current
                    }
                })
            })
        {
            admitted.insert(path.as_str(), Some(metadata));
        }
    }
    admitted
}

fn recover_one(
    root: &Path,
    db: &Connection,
    id: &str,
    live_root: Option<(&Identity, &Identity)>,
) -> Result<(), String> {
    if let Some(registry) = scratch::Registry::known(root)? {
        let evidence = recovery_evidence(db, id)?;
        if registry.retained("restore_addition", id, &evidence.intent_hash)? {
            return Ok(());
        }
    }
    if !db.is_autocommit() {
        return Err("公開結果が未確定のため復元追加物を保持します".into());
    }
    let saved = match load_effective(root, db, id) {
        Ok(saved) => saved,
        Err(_) => return attention(db, id, "restore_manifest_invalid"),
    };
    let published: bool = db
        .query_row(
            "SELECT state='published' FROM restore_batches WHERE batch_id=?1",
            params![saved.manifest.batch],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if published {
        db.execute("UPDATE maintenance_operations SET state='completed',error_code=NULL,updated_at=?1 WHERE id=?2 AND state!='completed'",params![now_ms()?,id]).map_err(|e|e.to_string())?;
        return Ok(()); // Do not stat, hash, repair or delete published assets.
    }
    if saved.state == "completed" {
        return attention(db, id, "restore_batch_state_invalid");
    }
    directory(root)?;
    let current =
        Identity::read(&crate::native_fs::symlink_metadata(root).map_err(|e| e.to_string())?)?;
    #[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
    let saved = {
        let mut saved = saved;
        if live_root.is_none() {
            let perturb = |identity: &mut Identity| {
                crate::storage::test_support::relocation_identity::perturb(
                    "restore-saved",
                    &mut identity.device,
                    &mut identity.inode,
                );
            };
            perturb(&mut saved.manifest.root);
            for (_, identity) in saved.targets.values_mut() {
                if let Some(identity) = identity {
                    perturb(identity);
                }
            }
        }
        saved
    };
    let root_matches = match live_root {
        Some((recorded, admitted)) => saved.manifest.root == *recorded && current == *admitted,
        None => saved.manifest.root.same_persistent(&current),
    };
    if !root_matches {
        return attention(db, id, "restore_root_changed");
    }
    for (target, _) in saved.targets.values() {
        if target.kind == "directory" && target.path.split('/').count() == 2 {
            let meeting = target
                .path
                .rsplit('/')
                .next()
                .ok_or("復元会議パスが不正です")?;
            if db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM meetings WHERE id=?1)",
                    params![meeting],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|e| e.to_string())?
            {
                return attention(db, id, "restore_target_referenced");
            }
        }
        if target.kind == "file"
            && db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM file_assets WHERE relative_path=?1)",
                    params![target.path],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|e| e.to_string())?
        {
            return attention(db, id, "restore_target_referenced");
        }
    }
    // Intent/ownership is already durable. Cleanup can safely replay installing
    // markers after a crash. Clear identities only AFTER unlinks are synced.
    let admitted = admit_targets(root, &saved, live_root.is_none());
    let mut changed = false;
    for (target, _) in saved.targets.values().rev() {
        if target.kind == "shared_directory" {
            continue;
        }
        let metadata = match admitted.get(target.path.as_str()) {
            Some(Some(metadata)) => metadata,
            Some(None) => {
                if !matches!(crate::native_fs::symlink_metadata(root.join(&target.path)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound)
                {
                    changed = true;
                }
                continue;
            }
            None => {
                changed = true;
                continue;
            }
        };
        if parents(root, &current, &target.path, &admitted).is_err() {
            changed = true;
            continue;
        }
        let path = root.join(&target.path);
        let removal = crate::native_fs::remove_owned(&path, metadata);
        if removal.is_err() {
            changed = true;
            continue;
        }
        sync(path.parent().ok_or("復元回収の親がありません")?)?;
    }
    if changed {
        return attention(db, id, "restore_paths_changed");
    }
    require_directory(root, &current)?;
    sync(root)?;
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE maintenance_operations SET state='cleanup',updated_at=?1 WHERE id=?2",
        params![now_ms()?, id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE maintenance_paths SET identity_json=NULL,identity_hash=NULL WHERE operation_id=?1",
        params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute("UPDATE maintenance_operations SET state='recovered',progress_json='{\"owned\":0}',error_code=NULL,updated_at=?1 WHERE id=?2",params![now_ms()?,id]).map_err(|e|e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}
#[cfg(test)]
pub(in crate::storage::backup) fn recover_all(root: &Path, db: &Connection) -> Result<(), String> {
    recover_with_policy(root, db, Ok(None))
}
pub(in crate::storage::backup) fn recover_with_policy(
    root: &Path,
    db: &Connection,
    registry: Result<Option<&scratch::Registry>, &str>,
) -> Result<(), String> {
    let pending:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM maintenance_operations WHERE kind='restore_addition' AND state NOT IN ('completed','recovered'))",[],|r|r.get(0)).map_err(|e|e.to_string())?;
    if !pending {
        return Ok(());
    }
    let registry = registry?;
    if schema(db)? != schema(&portable::schema()?)? {
        return Err("復元回収前の保存先SQL定義が信頼済み定義と一致しません".into());
    }
    let mut query=db.prepare("SELECT id FROM maintenance_operations WHERE kind='restore_addition' AND state NOT IN ('completed','recovered') ORDER BY created_at,id").map_err(|e|e.to_string())?;
    let ids = query
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Vec<_>>();
    drop(query);
    let mut errors = Vec::new();
    for id in ids {
        let result = (|| {
            let id = id.map_err(|e| e.to_string())?;
            if let Some(registry) = registry {
                let evidence = recovery_evidence(db, &id)?;
                if registry.retained("restore_addition", &id, &evidence.intent_hash)? {
                    return Ok(());
                }
            }
            recover_one(root, db, &id, None).map_err(|error| format!("{id}: {error}"))
        })();
        if let Err(error) = result {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" / "))
    }
}

pub(in crate::storage::backup) fn recovery_evidence(
    db: &Connection,
    id: &str,
) -> Result<recovery::Evidence, String> {
    if !uuid(id) || schema(db)? != schema(&portable::schema()?)? {
        return Err("復元回収の台帳定義またはIDが不正です".into());
    }
    let (batch,json,sha,state,error,progress,created,updated):(String,String,String,String,Option<String>,String,i64,i64)=db.query_row("SELECT restore_batch_id,target_manifest_json,target_hash,state,error_code,progress_json,created_at,updated_at FROM maintenance_operations WHERE id=?1 AND kind='restore_addition'",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).map_err(|e|e.to_string())?;
    if !uuid(&batch)
        || json.len() > 65536
        || sha.len() != 64
        || progress.len() > 4096
        || error.as_ref().is_some_and(|e| e.len() > 8192)
    {
        return Err("復元回収の記録が表示上限を超えています".into());
    }
    let batch_state: String = db
        .query_row(
            "SELECT state FROM restore_batches WHERE batch_id=?1",
            params![batch],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let mut intent = Sha256::new();
    intent.update(serde_json::to_vec(&(id, batch, json, sha, created)).map_err(|e| e.to_string())?);
    let status = mon_core::hash::sha256_hex(
        serde_json::to_vec(&(&state, &error, progress, updated, &batch_state))
            .map_err(|e| e.to_string())?,
    );
    let mut paths = std::collections::BTreeSet::new();
    let mut count = 0;
    let mut q=db.prepare("SELECT relative_path,kind,size_bytes,content_hash,identity_json,identity_hash FROM maintenance_paths WHERE operation_id=?1 ORDER BY relative_path LIMIT 200001").map_err(|e|e.to_string())?;
    let mut rows = q.query(params![id]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        count += 1;
        if count > MAX_PATHS {
            return Err("復元回収の対象が表示上限を超えています".into());
        }
        let entry: (
            String,
            String,
            Option<i64>,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = (
            row.get(0).map_err(|e| e.to_string())?,
            row.get(1).map_err(|e| e.to_string())?,
            row.get(2).map_err(|e| e.to_string())?,
            row.get(3).map_err(|e| e.to_string())?,
            row.get(4).map_err(|e| e.to_string())?,
            row.get(5).map_err(|e| e.to_string())?,
        );
        let parts: Vec<_> = entry.0.split('/').collect();
        // Never offer the shared meetings directory or an invalid path for a
        // recursive inventory. Keeping an invalid manifest still deletes none.
        if entry.1 == "directory"
            && parts.len() == 2
            && matches!(parts[0], "meetings" | "voices")
            && uuid(parts[1])
        {
            paths.insert(entry.0.clone());
        }
        intent.update(serde_json::to_vec(&entry).map_err(|e| e.to_string())?);
        intent.update(b"\n");
    }
    Ok(recovery::Evidence {
        item: recovery::Item {
            source: recovery::Source::RestoreAddition,
            operation_id: id.into(),
            paths: paths.into_iter().collect(),
            registered_paths: count,
            reason: error.unwrap_or_else(|| "未公開の復元追加物を回収できていません".into()),
            retained: false,
        },
        state,
        intent_hash: mon_core::hash::sha256_output_hex(intent.finalize()),
        status_hash: status,
        live: batch_state == "published",
    })
}
// A transfer preserves even an invalid/explicitly kept operation, but must not
// turn its historical proof into ownership of a newly copied inode.
#[cfg(any(target_os = "macos", windows))]
#[cfg(any(test, feature = "test-support"))]
pub(in crate::storage::backup) fn source_record_valid(
    root: &Path,
    db: &Connection,
    id: &str,
) -> bool {
    load_effective(root, db, id).is_ok_and(|s| {
        crate::native_fs::symlink_metadata(root).is_ok_and(|m| {
            Identity::read(&m).is_ok_and(|current| s.manifest.root.same_persistent(&current))
        })
    })
}
#[cfg(any(test, feature = "test-support"))]
pub(in crate::storage::backup) fn recover_selected(
    root: &Path,
    db: &Connection,
    id: &str,
    registry: &scratch::Registry,
) -> Result<(), String> {
    let evidence = recovery_evidence(db, id)?;
    if evidence.live || registry.retained("restore_addition", id, &evidence.intent_hash)? {
        return Err("公開済みまたは保持して確認済みの対象は回収しません".into());
    }
    recover_one(root, db, id, None)
}

#[cfg(all(feature = "test-support", target_os = "macos"))]
pub(in crate::storage::backup) mod test_support;

#[cfg(test)]
#[path = "../../../storage_integration_tests/retained/backup/publication/journal/tests.rs"]
mod tests;
