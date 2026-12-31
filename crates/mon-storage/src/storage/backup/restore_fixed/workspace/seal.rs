//! Complete reconstruction, verify it, then close and reopen read-only.
//! The resulting capability is not live publication or scheduler permission.
use super::super::super::restore_ids::RestoreIds;
use super::super::super::*;
#[cfg(any(test, feature = "test-support"))]
use super::super::FixedData;
use crate::native_fs::Metadata;
use std::collections::BTreeMap;

pub(in crate::storage::backup) struct SealedWorkspace {
    database: Connection,
    stage: scratch::Stage,
    database_stamp: Metadata,
    identity_proof: (String, String, i64),
    batch_id: String,
    archive_id: String,
    required_bytes: u64,
    // 保存先の相対パスごとの、置く元の音声。
    sources: BTreeMap<String, Source>,
}

fn schema(db: &Connection) -> Result<Vec<(String, String, String)>, String> {
    db.prepare("SELECT type,name,sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY type,name")
        .map_err(|e|e.to_string())?.query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|e|e.to_string())?
        .collect::<Result<_,_>>().map_err(|e|e.to_string())
}

fn uuid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}

fn root(stage: &scratch::Stage) -> Result<PathBuf, String> {
    let metadata = crate::native_fs::symlink_metadata(stage.path()).map_err(|e| e.to_string())?;
    if !metadata.is_dir() {
        return Err("復元専用領域が変更されています".into());
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    if metadata.mode() & 0o077 != 0 {
        return Err("復元専用領域の非公開権限が変更されています".into());
    }
    stage.path().canonicalize().map_err(|e| e.to_string())
}

fn regular(path: &Path) -> Result<(), String> {
    let metadata = crate::native_fs::symlink_metadata(path)
        .map_err(|e| format!("復元ファイル確認 {}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err("復元管理対象は通常ファイルに限ります".into());
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    if metadata.nlink() != 1 {
        return Err("復元管理対象に外部とのハードリンクがあります".into());
    }
    if metadata.mode() & 0o077 != 0 {
        return Err("復元管理対象の非公開権限が変更されています".into());
    }
    Ok(())
}

/// 展開して照合した音声。作業領域へは複製せず、確認用の展開先から直接置く。
pub(in crate::storage::backup) struct Source {
    pub path: PathBuf,
    pub stamp: Metadata,
    pub size: u64,
    pub hash: String,
}

// 中身は読み直さない。展開時からサイズ・更新日時・ファイルIDが変わっていないことを確かめる。
// 中身は、保存先に置いた後の読み戻しで照合する。
fn verify_source(source: Option<&Source>, size: u64, hash: &str) -> Result<bool, String> {
    let Some(source) = source else {
        return Ok(false);
    };
    regular(&source.path)?;
    let now = crate::native_fs::symlink_metadata(&source.path).map_err(|e| e.to_string())?;
    Ok(source.size == size && source.hash == hash && same_file(&source.stamp, &now))
}

fn verify_assets(
    db: &Connection,
    sources: &BTreeMap<String, Source>,
    check: &impl Fn() -> bool,
) -> Result<u64, String> {
    let mut total = 0_u64;
    let mut query=db.prepare("SELECT id,meeting_id,relative_path,state,size_bytes,content_hash FROM file_assets ORDER BY id").map_err(|e|e.to_string())?;
    let mut rows = query.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        check_cancelled(check)?;
        let id: String = row.get(0).map_err(|e| e.to_string())?;
        let meeting: String = row.get(1).map_err(|e| e.to_string())?;
        let relative: String = row.get(2).map_err(|e| e.to_string())?;
        let state: String = row.get(3).map_err(|e| e.to_string())?;
        let size: i64 = row.get(4).map_err(|e| e.to_string())?;
        let hash: String = row.get(5).map_err(|e| e.to_string())?;
        if size < 0
            || !portable::valid_hash(&hash)
            || !uuid(&id)
            || !uuid(&meeting)
            || relative != format!("meetings/{meeting}/restored/{id}")
        {
            return Err("復元管理ファイルの登録情報が不正です".into());
        }
        if state == "ready" {
            if !verify_source(sources.get(&relative), size as u64, &hash)? {
                return Err("復元管理ファイルのSHA・容量が一致しません".into());
            }
            total = total
                .checked_add(size as u64)
                .ok_or("復元管理ファイル容量が範囲外です")?;
        } else if state != "missing" {
            return Err("復元管理ファイルに未完了・破損・削除待ちの状態があります".into());
        }
    }
    for asset in crate::storage::voice::audio::assets(db)? {
        check_cancelled(check)?;
        let person: String = db
            .query_row(
                "SELECT person_id FROM voice_samples WHERE id=?1",
                [&asset.id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if crate::storage::voice::audio::relative(&person, &asset.id)? != asset.relative_path {
            return Err("復元登録音声の所属が不正です".into());
        }
        if !verify_source(
            sources.get(&asset.relative_path),
            asset.size_bytes as u64,
            &asset.content_hash,
        )? {
            return Err("復元登録音声のSHA・容量が一致しません".into());
        }
        total = total
            .checked_add(asset.size_bytes as u64)
            .ok_or("登録音声容量が範囲外です")?;
    }
    Ok(total)
}

// 作業領域に作るのはDBだけ。
fn inventory(root: &Path, check: &impl Fn() -> bool) -> Result<(), String> {
    for item in std::fs::read_dir(root).map_err(|e| e.to_string())? {
        check_cancelled(check)?;
        let item = item.map_err(|e| e.to_string())?;
        if item.file_name() != "fixed.sqlite3"
            || !item.file_type().map_err(|e| e.to_string())?.is_file()
        {
            return Err("復元専用領域に未登録ファイルがあります".into());
        }
    }
    Ok(())
}

impl SealedWorkspace {
    pub(in crate::storage::backup) fn prepare_current(
        ids: &RestoreIds<'_>,
        parent: &Path,
        check: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        ids.source().verify_validation_database(check)?;
        let stage = archive::private_stage(parent)?;
        let image = stage.path().join("fixed.sqlite3");
        let map = |domain: &str, meeting: &str, key: &str| ids.get(domain, meeting, key);
        let paths = |meeting: &str, asset: &str| -> Result<String, String> {
            if meeting.is_empty() {
                let person: String = ids
                    .source()
                    .database
                    .query_row(
                        "SELECT person_id FROM voice_samples WHERE id=?1",
                        [asset],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                crate::storage::voice::audio::relative(
                    &ids.get("voice_people", "", &person)?,
                    &ids.get("voice_samples", "", asset)?,
                )
            } else {
                Ok(format!(
                    "meetings/{}/restored/{}",
                    ids.get("meetings", "", meeting)?,
                    ids.get("file_assets", meeting, asset)?
                ))
            }
        };
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut database = ids
            .source()
            .contents
            .write_database(&image, &map, &paths, check)?;
        #[cfg(test)]
        database
            .commit_hook(Some(|| {
                use super::super::super::counted;
                counted::add(&counted::PROVENANCE_COMMITS);
                false
            }))
            .map_err(|e| e.to_string())?;
        // 1行ずつ確定すると行ごとにディスクへ同期するので、まとめて1回で確定する。
        let provenance = database
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        ids.visit_mappings(check, |m| {
            if !super::super::super::ledger::valid_domain(&m.domain) {return Ok(());}
            let meeting=if m.domain=="meetings" {Some(m.target.clone())} else if m.scope.is_empty() {None} else {Some(ids.get("meetings","",&m.scope)?)};
            database.execute("INSERT INTO restore_provenance(id,meeting_id,domain,entity_key,source_archive,source_scope,source_key,restore_batch,restored_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![Uuid::new_v4().to_string(),meeting,m.domain,m.target,ids.archive_id,m.scope,m.source,ids.batch_id,now_ms()?]).map_err(|e|e.to_string())?;
            Ok(())
        })?;
        provenance.commit().map_err(|e| e.to_string())?;
        let mut sources = BTreeMap::new();
        for entry in &ids.source().manifest.entries {
            check_cancelled(check)?;
            let Some(old) = entry.asset_id.as_deref() else {
                continue;
            };
            let relative = paths(entry.meeting_id.as_deref().unwrap_or(""), old)?;
            let (path, stamp) = ids.source().owned_asset(old)?;
            sources.insert(
                relative,
                Source {
                    path,
                    stamp,
                    size: entry.size,
                    hash: entry.sha256.clone(),
                },
            );
        }
        mon_core::observation::stage("checking_restore", None, "bytes");
        portable::validate_scopes(&database)?;
        super::super::super::ledger::validate_provenance(&database, check)?;
        let bytes = verify_assets(&database, &sources, check)?;
        inventory(stage.path(), check)?;
        database.close().map_err(|(_, e)| e.to_string())?;
        // 作った内容は上で検査した。以後は中身を読まず、同じファイルのままかを比べる。
        let stamp = crate::native_fs::symlink_metadata(&image).map_err(|e| e.to_string())?;
        let database = read_only(&image)?;
        let required_bytes = stamp
            .len()
            .checked_mul(2)
            .and_then(|n| n.checked_add(bytes))
            .ok_or("復元容量が範囲外です")?;
        let result = Self {
            database,
            stage,
            database_stamp: stamp,
            identity_proof: super::super::super::ledger::BatchPlan::new(ids, check)?.proof(),
            batch_id: ids.batch_id.clone(),
            archive_id: ids.archive_id.clone(),
            required_bytes,
            sources,
        };
        result.verify(check)?;
        Ok(result)
    }

    pub(in crate::storage::backup) fn matches_ids(
        &self,
        ids: &RestoreIds<'_>,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if self.batch_id != ids.batch_id
            || self.archive_id != ids.archive_id
            || self.identity_proof
                != super::super::super::ledger::BatchPlan::new(ids, check)?.proof()
        {
            return Err("復元専用領域と公開するID対応が一致しません".into());
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::storage::backup) fn prepare(
        fixed: &FixedData<'_, '_>,
        parent: &Path,
        check: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        Self::prepare_current(fixed.ids, parent, check)
    }

    pub(in crate::storage::backup) fn verify(
        &self,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        check_cancelled(check)?;
        let owned = root(&self.stage)?;
        let image = owned.join("fixed.sqlite3");
        regular(&image)?;
        if !self.same_database(&image)? {
            return Err("検証済み復元DBが変更されています".into());
        }
        verify_assets(&self.database, &self.sources, check)?;
        inventory(&owned, check)?;
        if !self.same_database(&image)? {
            return Err("復元再検査中にDBが変更されています".into());
        }
        Ok(())
    }

    fn same_database(&self, image: &Path) -> Result<bool, String> {
        let now = crate::native_fs::symlink_metadata(image).map_err(|e| e.to_string())?;
        Ok(same_file(&self.database_stamp, &now))
    }

    pub(in crate::storage::backup) fn required_bytes(&self) -> u64 {
        self.required_bytes
    }

    pub(in crate::storage::backup) fn source(&self, relative: &str) -> Result<&Source, String> {
        self.sources
            .get(relative)
            .ok_or_else(|| "検査済み管理ファイルがありません".into())
    }

    pub(in crate::storage::backup) fn audio_bytes(&self) -> u64 {
        self.sources.values().map(|source| source.size).sum()
    }

    pub(in crate::storage::backup) fn connection(&self) -> &Connection {
        &self.database
    }

    pub(in crate::storage::backup) fn root_path(&self) -> Result<PathBuf, String> {
        root(&self.stage)
    }
}
