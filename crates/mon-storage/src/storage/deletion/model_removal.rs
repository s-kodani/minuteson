//! Fixed model body removal. Immutable history and proof slots are retained.
//! Normal names are never unlinked; only exact, journaled reserved names are.
use super::super::{hash_file, usages, Entry, Observation};
use super::{active, read_with_progress, Prepared};
use crate::storage::deletion::fs::NativeProof as _;
use crate::storage::deletion::fs::{Directory, Identity, Proof};
use crate::storage::{self, Storage};
use mon_core::operation::MaintenanceAdmission;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::Ordering,
};

const MAX_ROOTS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    before: Proof,
    staged: Option<Proof>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Removing,
    Completed,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Progress {
    version: u32,
    phase: Phase,
    census_hash: String,
    next: usize,
    pending: Option<Pending>,
    /// 以前の形式の再確認の参照。値がある記録は不正とする。保存済みの記録に
    /// 項目があるため、`previously_completed` と合わせて書き方は変えない。
    confirmation: Option<serde_json::Value>,
    previously_completed: bool,
}
impl Progress {
    /// Before this progress is rewritten or copied into a new record.
    fn drop_retired(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.before.drop_retired();
            if let Some(staged) = &mut pending.staged {
                staged.drop_retired();
            }
        }
    }
    fn encode(&self) -> Result<String, String> {
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if json.len() > 4096 {
            return Err("モデル削除の進捗が容量上限を超えています".into());
        }
        Ok(json)
    }
    fn state(&self) -> &'static str {
        if self.phase == Phase::Completed {
            "completed"
        } else {
            "installing"
        }
    }
    fn validate(&self, saved: &Prepared, entries: &[Observation]) -> Result<(), String> {
        if self.version != 4
            || self.confirmation.is_some()
            || self.previously_completed
            || self.census_hash != saved.header.census_hash
            || self.next > entries.len()
            || (self.phase == Phase::Completed
                && (self.next != entries.len() || self.pending.is_some()))
        {
            return Err("モデル削除の進捗・固定対象が不正です".into());
        }
        if let Some(pending) = &self.pending {
            let target = entries
                .iter()
                .rev()
                .nth(self.next)
                .ok_or("モデル削除カーソルが範囲外です")?;
            let original = target
                .proof
                .as_ref()
                .ok_or("欠落モデルを移動対象へ採用しません")?;
            pending.before.validate(target.entry.directory)?;
            if (target.entry.directory && pending.before.identity != original.identity)
                || (!target.entry.directory && pending.before != *original)
            {
                return Err("モデル移動前の証拠が確認対象と一致しません".into());
            }
            if let Some(staged) = &pending.staged {
                staged.validate(target.entry.directory)?;
                if !staged.matches_after_rename(&pending.before) {
                    return Err("モデル移動後の実体が不正です".into());
                }
            }
        }
        Ok(())
    }
    fn reserved(&self, operation: &str, index: usize) -> String {
        format!(".mon-delete-model-{operation}-{index}")
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    saved: Prepared,
    progress: Progress,
    observations: Vec<Observation>,
}
impl Receipt {
    pub(in crate::storage::deletion) fn operation(&self) -> &str {
        &self.saved.header.operation_id
    }
    pub(in crate::storage::deletion::models) fn recorded_policy(
        &self,
        storage: &Storage,
    ) -> Result<bool, String> {
        let db = storage.connection.observed_lock()?;
        self.verify_saved(&db)?;
        Ok(self.saved.include_unregistered())
    }
    pub(in crate::storage::deletion::models) fn confirmed(&self) -> &Prepared {
        &self.saved
    }
    pub(in crate::storage::deletion::models) fn entries(&self) -> Vec<Entry> {
        self.observations.iter().map(|o| o.entry.clone()).collect()
    }
    pub(in crate::storage::deletion::models) fn processed_paths(&self) -> usize {
        self.progress.next
    }
    pub(in crate::storage::deletion::models) fn roots(&self) -> Result<Vec<String>, String> {
        review_roots(
            &self.saved,
            &self.observations,
            &self.progress,
            &self.saved.header.operation_id,
        )
    }
    pub(in crate::storage::deletion::models) fn verify_live(
        &self,
        storage: &Storage,
        lease: &dyn MaintenanceAdmission,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        active(lease, check)?;
        let db = storage.connection.observed_lock()?;
        verify_remaining(storage, &db, self, &|| check() || lease.cancelled())?;
        active(lease, check)
    }
    pub(in crate::storage::deletion) fn load(
        db: &Connection,
        operation: &str,
    ) -> Result<Self, String> {
        let (state, json): (String, String) = db
            .query_row(
                "SELECT state,progress_json FROM maintenance_operations WHERE id=?1",
                params![operation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let progress: Progress = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        if progress.state() != state || progress.encode() != Ok(json.clone()) {
            return Err("モデル削除の進捗が正規形式と一致しません".into());
        }
        let saved = read_with_progress(db, operation, Some((&state, &json)))?;
        let observations = original_observations(&saved);
        progress.validate(&saved, &observations)?;
        Ok(Self {
            saved,
            progress,
            observations,
        })
    }
    pub(in crate::storage::deletion) fn verify_saved(&self, db: &Connection) -> Result<(), String> {
        if Self::load(db, &self.saved.header.operation_id)? != *self {
            return Err("モデル削除の保存進捗が変更されています".into());
        }
        Ok(())
    }
    pub(in crate::storage::deletion) fn verify_anchor(
        &self,
        storage: &Storage,
    ) -> Result<(), String> {
        if storage.retired.load(Ordering::Acquire)
            || storage.maintenance.load(Ordering::Acquire)
            || storage.managed_anchor.identity()? != self.identity()
        {
            return Err("モデル削除の現在の削除要求・保存先・DB実体が一致しません".into());
        }
        Ok(())
    }
    pub(in crate::storage::deletion) fn verify_review_anchor(
        &self,
        storage: &Storage,
        db: &Connection,
    ) -> Result<(), String> {
        if self.verify_anchor(storage).is_ok() {
            return Ok(());
        }
        let identity = self.identity();
        if storage.retired.load(Ordering::Acquire)
            || storage.maintenance.load(Ordering::Acquire)
            || !self.completed()
            || !storage.managed_anchor.matches_model_reconfirmation_root(
                db,
                self.operation(),
                &identity.0,
                &identity.1,
            )?
        {
            return Err("モデル削除の再確認用の所有対応が一致しません".into());
        }
        Ok(())
    }
    pub(in crate::storage::deletion) fn verify_history_anchor(
        &self,
        db: &Connection,
        anchor: &crate::storage::deletion::fs::RootAnchor,
    ) -> Result<(), String> {
        let identity = self.identity();
        if !anchor.matches_history_root(db, self.operation(), &identity.0, &identity.1)? {
            return Err("モデル削除の有効な削除要求と保存領域が一致しません".into());
        }
        Ok(())
    }
    fn identity(&self) -> (Identity, Identity) {
        let snapshot = &self.saved.snapshot;
        (snapshot.storage_root.clone(), snapshot.database.clone())
    }
    pub fn completed(&self) -> bool {
        self.progress.phase == Phase::Completed
    }
    fn target(&self) -> Option<&Observation> {
        self.observations.iter().rev().nth(self.progress.next)
    }
    fn reserved(&self, index: usize) -> String {
        self.progress
            .reserved(&self.saved.header.operation_id, index)
    }
    fn metadata(&self, storage: &Storage, db: &Connection) -> Result<(), String> {
        self.verify_anchor(storage)?;
        self.metadata_common(storage, db)
    }
    fn metadata_common(&self, storage: &Storage, db: &Connection) -> Result<(), String> {
        // Cold startup deliberately leaves unrelated stale SQL work unchanged.
        // Only previously completed sources may use this lane; all public
        // callers still require the actual active shared maintenance lease.
        let cold_completed = storage.deletion_resume_restart_required() && self.completed();
        if !cold_completed {
            crate::storage::deletion::database::stopped_for_model_consent(db)?;
        }
        let (profiles, jobs, active_jobs) = usages(db, &self.saved.header.package_id)?;
        if crate::storage::deletion::fence::other_pending(
            db,
            Some(&self.saved.header.operation_id),
        )? || storage::model_placements::load_history(db, &self.saved.header.package_id)?
            != Some((
                self.saved.snapshot.record.clone(),
                self.saved.snapshot.placed,
            ))
            || profiles != self.saved.snapshot.profile_references
            || jobs != self.saved.snapshot.job_references
            || (!cold_completed && active_jobs != self.saved.snapshot.active_jobs)
        {
            return Err("モデル削除の配置・履歴・実行状態が変更されています".into());
        }
        Ok(())
    }
    fn save(
        &mut self,
        storage: &Storage,
        db: &Connection,
        mut next: Progress,
        lease: &dyn MaintenanceAdmission,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        active(lease, check)?;
        next.drop_retired();
        self.verify_saved(db)?;
        self.metadata(storage, db)?;
        next.validate(&self.saved, &self.observations)?;
        let valid = if next.next == self.progress.next + 1 {
            next.phase == Phase::Removing
                && next.pending.is_none()
                && (self.target().is_some_and(|o| o.proof.is_none())
                    || self
                        .progress
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.staged.is_some()))
        } else if next.next == self.progress.next && next.phase == Phase::Completed {
            self.progress.phase == Phase::Removing
                && next.next == self.observations.len()
                && next.pending.is_none()
                && self.progress.pending.is_none()
        } else if next.next == self.progress.next && next.phase == Phase::Removing {
            match (&self.progress.pending, &next.pending) {
                (None, Some(p)) => p.staged.is_none(),
                (Some(old), Some(p)) => {
                    old.before == p.before && old.staged.is_none() && p.staged.is_some()
                }
                _ => false,
            }
        } else {
            false
        };
        if !valid
            || next.version != self.progress.version
            || next.census_hash != self.progress.census_hash
            || next.confirmation != self.progress.confirmation
            || next.previously_completed != self.progress.previously_completed
        {
            return Err("モデル削除の進捗遷移が不正です".into());
        }
        let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        if tx.execute("UPDATE maintenance_operations SET state=?2,progress_json=?3,updated_at=max(updated_at,?4) WHERE id=?1 AND kind='delete_assets' AND state=?6 AND progress_json=?5",params![self.saved.header.operation_id,next.state(),next.encode()?,storage::now_ms()?,self.progress.encode()?,self.progress.state()]).map_err(|e|e.to_string())?!=1 {
            return Err("モデル削除進捗の確定対象が変更されています".into());
        }
        active(lease, check)?;
        self.verify_anchor(storage)?;
        tx.commit().map_err(|e| e.to_string())?;
        self.progress = next;
        Ok(())
    }
}

/// 確認した対象。パスはモデルの保存先からの相対パスにする。
fn original_observations(saved: &Prepared) -> Vec<Observation> {
    let package = &saved.header.package_id;
    let observations = saved
        .snapshot
        .observations
        .iter()
        .cloned()
        .map(|mut o| {
            o.entry.relative_path = if o.entry.relative_path.is_empty() {
                package.clone()
            } else {
                format!("{package}/{}", o.entry.relative_path)
            };
            o
        })
        .collect();
    observations
}
fn review_roots(
    saved: &Prepared,
    observations: &[Observation],
    progress: &Progress,
    operation: &str,
) -> Result<Vec<String>, String> {
    let mut roots = BTreeSet::from([saved.header.package_id.clone()]);
    for (index, o) in observations.iter().rev().enumerate() {
        if !o.entry.relative_path.contains('/') {
            roots.insert(progress.reserved(operation, index));
        }
    }
    if roots.len() > MAX_ROOTS {
        return Err("モデル削除の予約ルートが安全上限を超えています".into());
    }
    Ok(roots.into_iter().collect())
}
fn inventory(
    models_root: &Directory,
    saved: &Prepared,
    roots: &[String],
    check: &impl Fn() -> bool,
) -> Result<Vec<Observation>, String> {
    let mut all = BTreeMap::new();
    for root in roots {
        super::super::cancel(check)?;
        if let Some(child) = models_root.child(root)? {
            let registered = if *root == saved.header.package_id {
                super::super::expected(&saved.snapshot.record)
            } else {
                BTreeMap::new()
            };
            let mut local = BTreeMap::new();
            super::super::walk(
                &child,
                "",
                &registered,
                &mut local,
                super::super::Content::Read,
                check,
            )?;
            if all.len() + local.len() > super::super::MAX_ENTRIES {
                return Err("モデル削除の全対象が256件の上限を超えています".into());
            }
            for (path, mut o) in local {
                let full = if path.is_empty() {
                    root.clone()
                } else {
                    format!("{root}/{path}")
                };
                o.entry.relative_path = full.clone();
                all.insert(full, o);
            }
        }
    }
    models_root.verify()?;
    Ok(all.into_values().collect())
}

fn parent(
    models: &Directory,
    observations: &[Observation],
    path: &str,
) -> Result<Option<Directory>, String> {
    if !path.contains('/') {
        return Ok(None);
    } // Exact selected root uses models itself.
    let mut held: Option<Directory> = None;
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    let mut relative = String::new();
    for component in parent.split('/').filter(|s| !s.is_empty()) {
        relative = if relative.is_empty() {
            component.into()
        } else {
            format!("{relative}/{component}")
        };
        let expected = observations
            .iter()
            .find(|o| o.entry.relative_path == relative)
            .ok_or("モデル親の確認対象がありません")?;
        let child = held
            .as_ref()
            .unwrap_or(models)
            .child(component)?
            .ok_or("モデル親が消失しています")?;
        child.verify_identity(
            &expected
                .proof
                .as_ref()
                .ok_or("モデル親の確認実体がありません")?
                .identity,
        )?;
        held = Some(child);
    }
    Ok(held)
}
fn leaf(e: &Entry) -> &str {
    e.relative_path.rsplit('/').next().unwrap()
}
fn observed(dir: &Directory, name: &str, directory: bool) -> Result<Proof, String> {
    if directory {
        dir.child(name)?.ok_or("モデル対象がありません")?.proof()
    } else {
        Proof::read(&crate::native_fs::metadata(&dir.regular(name)?).map_err(|e| e.to_string())?)
    }
}
fn inspect(
    dir: &Directory,
    name: &str,
    target: &Entry,
    proof: &Proof,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    if target.directory {
        let child = dir.child(name)?.ok_or("モデルフォルダーがありません")?;
        child.verify_identity(&proof.identity)?;
        if !child.names(super::super::MAX_ENTRIES)?.is_empty() || child.proof()? != *proof {
            return Err("モデルフォルダーに未削除・未知の内容があります".into());
        }
    } else {
        let (actual, hash) = hash_file(dir, name, check)?;
        if actual != *proof || target.sha256.as_deref() != Some(hash.as_str()) {
            return Err("モデル内容・実体が変更されています".into());
        }
    }
    Ok(())
}
fn verify_remaining(
    storage: &Storage,
    db: &Connection,
    r: &Receipt,
    check: &impl Fn() -> bool,
) -> Result<Directory, String> {
    r.verify_saved(db)?;
    r.metadata(storage, db)?;
    verify_tree(storage, r, check)
}
fn verify_tree(
    _storage: &Storage,
    r: &Receipt,
    check: &impl Fn() -> bool,
) -> Result<Directory, String> {
    let models = Directory::root(Path::new(&r.saved.header.models_root))?;
    super::super::verify_model_folder(&models, &r.saved.snapshot.models_root)?;
    if r.saved.snapshot.directory_scope {
        let expected = r.observations.first().and_then(|o| o.proof.as_ref());
        crate::storage::deletion::directory_scope::verify(
            &models,
            &r.saved.header.package_id,
            &r.reserved(0),
            expected,
            r.progress
                .pending
                .as_ref()
                .map(|p| (&p.before, p.staged.as_ref())),
            r.progress.next == r.observations.len(),
        )?;
        for name in [r.saved.header.package_id.clone(), r.reserved(0)] {
            if let Some(package) = models.child(&name)? {
                super::super::require_closed_folder(&package)?;
            }
        }
        return Ok(models);
    }
    let roots = r.roots()?;
    let actual: BTreeMap<String, Observation> = inventory(&models, &r.saved, &roots, check)?
        .into_iter()
        .map(|o| (o.entry.relative_path.clone(), o))
        .collect();
    // Inspect only the model and exact historical/current reservation roots.
    let mut expected = BTreeMap::new();
    for (index, o) in r.observations.iter().rev().enumerate() {
        let path = &o.entry.relative_path;
        let reserved = r.reserved(index);
        let reserved_path = path.rsplit_once('/').map_or_else(
            || reserved.clone(),
            |(parent, _)| format!("{parent}/{reserved}"),
        );
        let original = actual.get(path);
        let staged = actual.get(&reserved_path);
        if index < r.progress.next || o.proof.is_none() {
            if original.is_some() || staged.is_some() {
                return Err("削除済み・欠落モデルが再出現しています".into());
            }
            continue;
        }
        if let Some(pending) = r
            .progress
            .pending
            .as_ref()
            .filter(|_| index == r.progress.next)
        {
            if let Some(staged) = staged {
                let proof = staged
                    .proof
                    .as_ref()
                    .ok_or("予約モデルの実体がありません")?;
                if original.is_some()
                    || !pending.staged.as_ref().map_or_else(
                        || proof.matches_after_rename(&pending.before),
                        |p| p == proof,
                    )
                {
                    return Err("モデル予約対象が変更されています".into());
                }
                let mut e = o.entry.clone();
                e.relative_path = reserved_path.clone();
                e.registered = false;
                e.changed = false;
                expected.insert(
                    reserved_path,
                    Observation {
                        entry: e,
                        proof: Some(proof.clone()),
                    },
                );
            } else if original.is_some() && pending.staged.is_none() {
                let mut candidate = o.clone();
                candidate.proof = Some(pending.before.clone());
                expected.insert(path.clone(), candidate);
            } else if original.is_some() || pending.staged.is_none() {
                return Err("未確定のモデル移動対象が消失しています".into());
            }
        } else {
            let mut candidate = o.clone();
            if o.entry.directory {
                let proof = original
                    .and_then(|o| o.proof.as_ref())
                    .ok_or("確認モデルフォルダーがありません")?;
                if proof.identity != o.proof.as_ref().unwrap().identity {
                    return Err("モデルフォルダーが置換されています".into());
                }
                candidate.proof = Some(proof.clone());
            }
            expected.insert(path.clone(), candidate);
        }
    }
    if actual != expected {
        return Err("モデル削除対象の追加・変更・消失があります。残りを再確認してください".into());
    }
    models.verify()?;
    Ok(models)
}

fn verify_unlocked(
    storage: &Storage,
    r: &Receipt,
    check: &impl Fn() -> bool,
) -> Result<Directory, String> {
    check_metadata(storage, r)?;
    let models = verify_tree(storage, r, check)?;
    check_metadata(storage, r)?;
    Ok(models)
}
fn check_metadata(storage: &Storage, r: &Receipt) -> Result<(), String> {
    let db = storage.connection.observed_lock()?;
    r.verify_saved(&db)?;
    r.metadata(storage, &db)
}
fn save_unlocked(
    storage: &Storage,
    r: &mut Receipt,
    next: Progress,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    let mut db = storage.connection.observed_lock()?;
    let writer = crate::storage::deletion::fence::write_model_removal(storage, &mut db, r, lease)?;
    let conn = writer.connection();
    r.save(storage, conn, next, lease, check)
}
fn resolve_unlocked(
    storage: &Storage,
    r: &Receipt,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    let mut db = storage.connection.observed_lock()?;
    let writer = crate::storage::deletion::fence::write_model_removal(storage, &mut db, r, lease)?;
    let conn = writer.connection();
    super::super::startup::resolve(storage, conn, r, check)
}

pub fn start(
    storage: &Storage,
    operation: &str,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<Receipt, String> {
    active(lease, check)?;
    let saved = {
        let db = storage.connection.observed_lock()?;
        super::read(&db, operation)?
    };
    let current = super::super::capture_mode(
        storage,
        Path::new(&saved.header.models_root),
        &saved.header.package_id,
        &saved.header.review_hash,
        &|| check() || lease.cancelled(),
        saved.snapshot.directory_scope,
    )?;
    let mut db = storage.connection.observed_lock()?;
    saved.verify_saved(&db)?;
    saved
        .snapshot
        .verify_metadata(storage, &db, Path::new(&saved.header.models_root), check)?;
    saved.verify_anchor(storage)?;
    crate::storage::deletion::database::stopped_for_model_consent(&db)?;
    if saved.kept
        || crate::storage::deletion::fence::other_pending(&db, Some(operation))?
        || !saved.snapshot.matches_current(&current)
    {
        return Err("モデル削除の開始対象が保存した削除要求と一致しません".into());
    }
    let progress = Progress {
        version: 4,
        phase: Phase::Removing,
        census_hash: saved.header.census_hash.clone(),
        next: 0,
        pending: None,
        confirmation: None,
        previously_completed: false,
    };
    progress.validate(&saved, &original_observations(&saved))?;
    for (index, o) in saved.snapshot.observations.iter().rev().enumerate() {
        let reserved = format!(".mon-delete-model-{operation}-{index}");
        let path = o
            .entry
            .relative_path
            .rsplit_once('/')
            .map_or_else(|| reserved.clone(), |(p, _)| format!("{p}/{reserved}"));
        if saved
            .snapshot
            .observations
            .iter()
            .any(|e| e.entry.present && e.entry.relative_path == path)
        {
            return Err("モデル削除の予約名が既に確認対象にあります".into());
        }
        if o.entry.relative_path.is_empty()
            && Directory::root(Path::new(&saved.header.models_root))?
                .optional_kind(&reserved)?
                .is_some()
        {
            return Err("モデル削除の予約ルートが既に存在します".into());
        }
    }
    let writer =
        crate::storage::deletion::fence::write_model_prepared(storage, &mut db, &saved, lease)?;
    let conn = writer.connection();
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    saved.verify_saved(&tx)?;
    active(lease, check)?;
    if tx.execute("UPDATE maintenance_operations SET state='installing',progress_json=?2,updated_at=max(updated_at,?3) WHERE id=?1 AND state='prepared' AND progress_json=?4",params![operation,progress.encode()?,storage::now_ms()?,super::INITIAL]).map_err(|e|e.to_string())?!=1 { return Err("モデル削除の開始状態が変更されています".into()); }
    active(lease, check)?;
    tx.commit().map_err(|e| e.to_string())?;
    Receipt::load(conn, operation)
}
fn run_directory(
    storage: &Storage,
    r: &mut Receipt,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<(), String> {
    let cancelled = || check() || lease.cancelled();
    let models = verify_unlocked(storage, r, &cancelled)?;
    if r.completed() {
        // A lost acknowledgement replays the validated terminal receipt. Its
        // immutable progress must not be saved as a new removal transition.
        return resolve_unlocked(storage, r, lease, check);
    }
    if let Some(target) = r.target().cloned() {
        if let Some(expected) = target.proof.as_ref() {
            let original = r.saved.header.package_id.clone();
            let reserved = r.reserved(0);
            let pending = r
                .progress
                .pending
                .as_ref()
                .map(|p| (p.before.clone(), p.staged.clone()));
            crate::storage::deletion::directory_scope::remove(
                &models,
                &original,
                &reserved,
                expected,
                pending,
                &cancelled,
                &|| storage.managed_anchor.verify(),
                |boundary| {
                    let mut next = r.progress.clone();
                    match boundary {
                        crate::storage::deletion::directory_scope::Boundary::Armed(before) => {
                            next.pending = Some(Pending {
                                before,
                                staged: None,
                            });
                            save_unlocked(storage, r, next, lease, check)?;
                            event("armed");
                        }
                        crate::storage::deletion::directory_scope::Boundary::Staged(staged) => {
                            next.pending
                                .as_mut()
                                .ok_or("移動前の記録がありません")?
                                .staged = Some(staged);
                            save_unlocked(storage, r, next, lease, check)?;
                            event("staged");
                        }
                    }
                    Ok(())
                },
            )?;
            event("unlinked");
        }
        let mut next = r.progress.clone();
        next.next += 1;
        next.pending = None;
        save_unlocked(storage, r, next, lease, check)?;
        event("advanced");
    }
    verify_unlocked(storage, r, &cancelled)?;
    let mut next = r.progress.clone();
    next.phase = Phase::Completed;
    save_unlocked(storage, r, next, lease, check)?;
    event("completed");
    verify_unlocked(storage, r, &cancelled)?;
    resolve_unlocked(storage, r, lease, check)
}
pub fn run(
    storage: &Storage,
    operation: &str,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<Receipt, String> {
    run_inner(storage, operation, lease, check, &|_| {})
}
fn run_inner(
    storage: &Storage,
    operation: &str,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<Receipt, String> {
    active(lease, check)?;
    let mut r = {
        let db = storage.connection.observed_lock()?;
        Receipt::load(&db, operation)?
    };
    if r.saved.snapshot.directory_scope {
        run_directory(storage, &mut r, lease, check, event)?;
        return Ok(r);
    }
    let cancelled = || check() || lease.cancelled();
    if r.completed() {
        verify_unlocked(storage, &r, &cancelled)?;
        resolve_unlocked(storage, &r, lease, &cancelled)?;
        return Ok(r);
    }
    mon_core::observation::stage("deleting_files", Some(r.observations.len() as u64), "paths");
    mon_core::observation::advance(r.progress.next as u64);
    while let Some(target) = r.target().cloned() {
        if target.entry.directory {
            crate::storage::deletion::verification::release_pins();
        }
        active(lease, check)?;
        let models = verify_unlocked(storage, &r, &cancelled)?;
        if target.proof.is_some() {
            let parent = parent(&models, &r.observations, &target.entry.relative_path)?;
            let dir = parent.as_ref().unwrap_or(&models);
            let name = leaf(&target.entry).to_string();
            let reserved = r.reserved(r.progress.next);
            if r.progress.pending.is_none() {
                if dir.optional_kind(&reserved)?.is_some() {
                    return Err("モデル削除予約名が既に存在します".into());
                }
                let before = if target.entry.directory {
                    observed(dir, &name, true)?
                } else {
                    target.proof.clone().unwrap()
                };
                inspect(dir, &name, &target.entry, &before, &cancelled)?;
                let mut next = r.progress.clone();
                next.pending = Some(Pending {
                    before,
                    staged: None,
                });
                save_unlocked(storage, &mut r, next, lease, check)?;
                event("armed");
            }
            let pending = r.progress.pending.clone().unwrap();
            if pending.staged.is_none() {
                if dir.optional_kind(&name)?.is_some() {
                    inspect(dir, &name, &target.entry, &pending.before, &cancelled)?;
                    event("beforeRename");
                    active(lease, check)?;
                    r.verify_anchor(storage)?;
                    check_metadata(storage, &r)?;
                    dir.rename_exclusive(&name, &reserved)?;
                    event("renamed");
                } else if dir.optional_kind(&reserved)?.is_none() {
                    return Err("未確定モデルが消失しています".into());
                }
                let staged = observed(dir, &reserved, target.entry.directory)?;
                if !staged.matches_after_rename(&pending.before) {
                    let _ = dir.rename_exclusive(&reserved, &name);
                    return Err("移動モデルが確認実体と一致しません。削除せず保持します".into());
                }
                inspect(dir, &reserved, &target.entry, &staged, &cancelled)?;
                let mut next = r.progress.clone();
                next.pending.as_mut().unwrap().staged = Some(staged);
                save_unlocked(storage, &mut r, next, lease, check)?;
                event("staged");
            } else if dir.optional_kind(&name)?.is_some() {
                return Err("移動済みモデルの元パスが再出現しました".into());
            }
            event("beforeUnlink");
            active(lease, check)?;
            r.verify_anchor(storage)?;
            let staged = r
                .progress
                .pending
                .as_ref()
                .unwrap()
                .staged
                .as_ref()
                .unwrap();
            if dir.optional_kind(&reserved)?.is_some() {
                inspect(dir, &reserved, &target.entry, staged, &cancelled)?;
                // Verify the entire remaining tree again at the irreversible
                // boundary; callbacks/racing external edits cannot expand it.
                verify_unlocked(storage, &r, &cancelled)?;
                check_metadata(storage, &r)?;
                dir.unlink_staged(&reserved, target.entry.directory, staged)?;
            } else {
                dir.sync()?;
            }
            event("unlinked");
        }
        let mut next = r.progress.clone();
        next.next += 1;
        next.pending = None;
        save_unlocked(storage, &mut r, next, lease, check)?;
        mon_core::observation::advance(1);
        event("advanced");
    }
    verify_unlocked(storage, &r, &cancelled)?;
    event("beforeComplete");
    active(lease, check)?;
    verify_unlocked(storage, &r, &cancelled)?;
    let mut next = r.progress.clone();
    next.phase = Phase::Completed;
    save_unlocked(storage, &mut r, next, lease, check)?;
    event("completed");
    verify_unlocked(storage, &r, &cancelled)?;
    resolve_unlocked(storage, &r, lease, &cancelled)?;
    Ok(r)
}

// Informational availability projection, not execution authority. Validate
// each known completed receipt; never trust a producer hint or raw JSON flag.
pub(in crate::storage) fn deleted(db: &Connection, package: &str) -> Result<bool, String> {
    if super::super::cleanup::unavailable(db, package)? {
        return Ok(true);
    }
    let ids=db.prepare("SELECT id FROM maintenance_operations WHERE kind='delete_assets' AND state='completed' AND json_extract(target_manifest_json,'$.subtype')='modelDeletion' AND json_extract(target_manifest_json,'$.packageId')=?1 ORDER BY id LIMIT 257").map_err(|e|e.to_string())?.query_map(params![package],|r|r.get::<_,String>(0)).map_err(|e|e.to_string())?.collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?;
    if ids.len() > 256 {
        return Err("モデル削除履歴が安全上限を超えています".into());
    }
    for id in &ids {
        let receipt = Receipt::load(db, id)?;
        if !receipt.completed() || receipt.saved.header.package_id != package {
            return Err("モデル削除の利用状態記録が不正です".into());
        }
    }
    Ok(!ids.is_empty())
}

#[cfg(any(test, feature = "test-support"))]
pub(in crate::storage::deletion::models) fn run_observed(
    storage: &Storage,
    operation: &str,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<Receipt, String> {
    run_inner(storage, operation, lease, check, event)
}

#[cfg(test)]
mod stored_format_tests {
    use super::*;

    /// 1.3.16 が書いた、フォルダー単位の進行中と完了の記録。読んで書き戻すと同じ文字列になる。
    #[test]
    fn model_removal_progress_written_by_released_versions_round_trips_unchanged() {
        for saved in [
            r#"{"version":4,"phase":"removing","censusHash":"57712b7284d5c21af28bc0ec23e7b3cf30adcb21fdbfd62a1d0bc7332ea33e22","next":0,"pending":{"before":{"identity":{"device":3606946911,"inode":3940649675387790,"birthSeconds":1798815933,"birthNanos":517771100,"mode":16832},"size":0,"links":1,"modifiedSeconds":0,"modifiedNanos":0},"staged":null},"confirmation":null,"previouslyCompleted":false}"#,
            r#"{"version":4,"phase":"removing","censusHash":"68dd5b43a5870d40091214dd37a818f5447fa2fd6169e1f71778f92e70e3e8a8","next":0,"pending":{"before":{"identity":{"device":3606946911,"inode":3377699721966479,"birthSeconds":1798815933,"birthNanos":621880100,"mode":16832},"size":0,"links":1,"modifiedSeconds":0,"modifiedNanos":0},"staged":{"identity":{"device":3606946911,"inode":3377699721966479,"birthSeconds":1798815933,"birthNanos":621880100,"mode":16832},"size":0,"links":1,"modifiedSeconds":0,"modifiedNanos":0}},"confirmation":null,"previouslyCompleted":false}"#,
            r#"{"version":4,"phase":"completed","censusHash":"445ad7410197979b99f1a53068cf62fde69b26ef7995ed97dfb50a4488464dc3","next":1,"pending":null,"confirmation":null,"previouslyCompleted":false}"#,
        ] {
            let progress: Progress = serde_json::from_str(saved).unwrap();
            assert_eq!(progress.encode().unwrap(), saved);
        }
    }
}
