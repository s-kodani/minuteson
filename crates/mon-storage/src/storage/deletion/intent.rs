//! Durable confirmation observations, not an ownership/unlink capability.
//! Only the server-owned controller can admit a reviewed deletion.
use super::{
    database::Scope,
    files::{self, Census, Entry, Manifest, Registered},
    fs::Proof,
};
use crate::storage::{now_ms, Storage};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_INTENT: usize = 65_536;
const MAX_OBSERVATION: usize = 1024;
const INITIAL_PROGRESS: &str = "{\"filePhase\":\"notStarted\"}";
const KEPT_PROGRESS: &str = "{\"filePhase\":\"notStarted\",\"kept\":true}";

fn hash(bytes: &[u8]) -> String {
    mon_core::hash::sha256_hex(bytes)
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|id| id.to_string() == s)
}
fn cancel(check: &impl Fn() -> bool) -> Result<(), String> {
    if check() {
        Err("削除の確認記録を取り消しました".into())
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Intent {
    version: u32,
    scope: Scope,
    // Header only: full entries live in maintenance_paths, not the 64KiB intent.
    file_header: Manifest,
    file_manifest_hash: String,
    path_count: usize,
    paths_hash: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Observation {
    proof: Option<Proof>,
    registered: Option<Registered>,
    stage_hint: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct PathRow {
    path: String,
    kind: String,
    size: Option<i64>,
    content_hash: Option<String>,
    observation: String,
    observation_hash: String,
}
fn encode<T: Serialize>(value: &T, limit: usize) -> Result<String, String> {
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    if json.len() > limit {
        Err("削除確認記録の容量上限を超えています".into())
    } else {
        Ok(json)
    }
}
fn paths_hash(rows: &[PathRow]) -> Result<String, String> {
    let mut digest = Sha256::new();
    digest.update(b"mon-delete-observed-paths-v1\0");
    for row in rows {
        let bytes = serde_json::to_vec(row).map_err(|e| e.to_string())?;
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    Ok(mon_core::hash::sha256_output_hex(digest.finalize()))
}
/// 中身を読まずに観測したファイルの `content_hash` 列に入れる印。この列は、ファイルの
/// 行では空にできない。中身の SHA-256 ではなく、ID・大きさ・更新日時から作る。
fn metadata_mark(proof: &Proof) -> Result<String, String> {
    let mut proof = proof.clone();
    proof.drop_retired();
    let mut digest = Sha256::new();
    digest.update(b"mon-delete-metadata-mark-v1\0");
    digest.update(serde_json::to_vec(&proof).map_err(|e| e.to_string())?);
    Ok(mon_core::hash::sha256_output_hex(digest.finalize()))
}
impl PathRow {
    fn from_entry(entry: &Entry) -> Result<Self, String> {
        let (size, content_hash) = if entry.directory {
            (None, None)
        } else if let Some(proof) = &entry.proof {
            (
                Some(i64::try_from(proof.size).map_err(|_| "ファイル容量が範囲外です")?),
                match &entry.sha256 {
                    Some(sha256) => Some(sha256.clone()),
                    None => Some(metadata_mark(proof)?),
                },
            )
        } else {
            let asset = entry
                .registered
                .as_ref()
                .ok_or("欠落対象の登録記録がありません")?;
            (Some(asset.size), Some(asset.sha256.clone()))
        };
        let observation = encode(
            &Observation {
                proof: entry.proof.clone(),
                registered: entry.registered.clone(),
                stage_hint: entry.stage_hint.clone(),
            },
            MAX_OBSERVATION,
        )?;
        Ok(Self {
            path: entry.path.clone(),
            kind: if entry.directory { "directory" } else { "file" }.into(),
            size,
            content_hash,
            observation_hash: hash(observation.as_bytes()),
            observation,
        })
    }
    fn entry(&self, manifest: &Manifest) -> Result<Entry, String> {
        self.entry_with_long_audio(manifest, None)
    }
    fn entry_with_long_audio(
        &self,
        manifest: &Manifest,
        long_audio: Option<&files::LongAudioPaths>,
    ) -> Result<Entry, String> {
        let long_allowed = long_audio.is_some_and(|p| p.contains(&self.path));
        if (!manifest.valid_observed_path(&self.path) && !long_allowed)
            || self.observation.len() > MAX_OBSERVATION
            || hash(self.observation.as_bytes()) != self.observation_hash
        {
            return Err("削除対象のパス・実体記録が不正です".into());
        }
        let observed: Observation =
            serde_json::from_str(&self.observation).map_err(|e| e.to_string())?;
        if long_allowed
            && (self.kind != "file"
                || observed.proof.is_none()
                || observed.registered.is_some()
                || observed.stage_hint.is_some())
        {
            return Err("長い音声予約パスに登録所有・フォルダー・欠落を採用しません".into());
        }
        if !files::valid_path(&self.path, &manifest.meeting_id)
            && (observed.registered.is_some() || observed.stage_hint.is_some())
        {
            return Err("予約ルートの観測へ以前の登録所有を採用しません".into());
        }
        if encode(&observed, MAX_OBSERVATION)? != self.observation {
            return Err("削除対象の実体記録が標準形式と一致しません".into());
        }
        let directory = match self.kind.as_str() {
            "directory" => true,
            "file" => false,
            _ => return Err("削除対象の種類が不正です".into()),
        };
        if let Some(asset) = &observed.registered {
            if asset.id.is_empty()
                || asset.id.len() > 256
                || asset.size < 0
                || !valid_hash(&asset.sha256)
                || !matches!(
                    asset.state.as_str(),
                    "ready" | "missing" | "corrupt" | "delete_pending"
                )
            {
                return Err("削除対象の登録資産記録が不正です".into());
            }
        }
        if observed.stage_hint.as_deref().is_some_and(|s| {
            !matches!(
                s,
                "recording"
                    | "recording_flac"
                    | "import"
                    | "transcription"
                    | "diarization"
                    | "minutes_generation"
            )
        }) {
            return Err("削除対象の由来候補が不正です".into());
        }
        if let Some(proof) = &observed.proof {
            proof.validate(directory)?;
        }
        if directory {
            if observed.proof.is_none()
                || observed.registered.is_some()
                || observed.stage_hint.is_some()
                || self.size.is_some()
                || self.content_hash.is_some()
            {
                return Err("削除対象フォルダーの記録が不正です".into());
            }
        } else {
            if manifest.is_tree_root(&self.path)
                || self.size.is_none_or(|s| s < 0)
                || !self.content_hash.as_deref().is_some_and(valid_hash)
            {
                return Err("削除対象ファイルの記録が不正です".into());
            }
            if let Some(proof) = &observed.proof {
                if self.size != Some(proof.size as i64) {
                    return Err("削除対象容量が実体記録と一致しません".into());
                }
            } else if observed.stage_hint.is_some()
                || observed.registered.as_ref().is_none_or(|a| {
                    self.size != Some(a.size)
                        || self.content_hash.as_deref() != Some(a.sha256.as_str())
                })
            {
                return Err("欠落対象を実在ファイルとして採用しません".into());
            }
        }
        Ok(Entry {
            path: self.path.clone(),
            directory,
            sha256: match &observed.proof {
                Some(proof) if self.content_hash.as_deref() == Some(&metadata_mark(proof)?) => None,
                Some(_) => self.content_hash.clone(),
                None => None,
            },
            proof: observed.proof,
            registered: observed.registered,
            stage_hint: observed.stage_hint,
        })
    }
}
impl Intent {
    fn from_census(census: &Census, rows: &[PathRow]) -> Result<Self, String> {
        Self::from_parts(census.scope(), census.manifest(), rows)
    }
    fn from_parts(scope: &Scope, manifest: &Manifest, rows: &[PathRow]) -> Result<Self, String> {
        let mut header = manifest.clone();
        header.entries.clear();
        Ok(Self {
            version: if manifest.directory_scope() { 2 } else { 1 },
            scope: scope.clone(),
            file_header: header,
            file_manifest_hash: hash(encode(manifest, 64 * 1024 * 1024)?.as_bytes()),
            path_count: rows.len(),
            paths_hash: paths_hash(rows)?,
        })
    }
    pub(super) fn validate(&self, db: &Connection) -> Result<(), String> {
        self.require_directory_scope()?;
        self.validate_observation_format(db)
    }
    fn require_directory_scope(&self) -> Result<(), String> {
        if !self.file_header.directory_scope() {
            return Err("会議の削除記録は現行のフォルダー確認形式が必要です".into());
        }
        Ok(())
    }
    // Audio-only snapshots share canonical observations, not whole-meeting
    // deletion admission. Keep this check independent of that scope guard.
    fn validate_observation_format(&self, db: &Connection) -> Result<(), String> {
        self.scope.validate_format(db)?;
        self.file_header.root.validate(true)?;
        self.file_header.database.validate(false)?;
        self.file_header.validate_roots()?;
        if self.version
            != if self.file_header.directory_scope() {
                2
            } else {
                1
            }
            || !self.file_header.entries.is_empty()
            || self.file_header.meeting_id != self.scope.meeting_id
            || self.file_header.database_scope_hash != self.scope.hash()?
            || self.path_count > files::MAX_ENTRIES
            || !valid_hash(&self.paths_hash)
            || !valid_hash(&self.file_manifest_hash)
        {
            return Err("削除の固定確認記録が不正です".into());
        }
        Ok(())
    }
    fn manifest(&self, rows: &[PathRow]) -> Result<Manifest, String> {
        self.manifest_with_long_audio(rows, None)
    }
    fn manifest_with_long_audio(
        &self,
        rows: &[PathRow],
        long_audio: Option<&files::LongAudioPaths>,
    ) -> Result<Manifest, String> {
        if self.path_count != rows.len() || paths_hash(rows)? != self.paths_hash {
            return Err("削除対象のパス一覧が変更または欠落しています".into());
        }
        let mut manifest = self.file_header.clone();
        let mut previous: Option<&str> = None;
        for row in rows {
            if previous.is_some_and(|p| p >= row.path.as_str()) {
                return Err("削除対象の順序・重複が不正です".into());
            }
            previous = Some(&row.path);
            let entry = match long_audio {
                Some(_) => row.entry_with_long_audio(&manifest, long_audio)?,
                None => row.entry(&manifest)?,
            };
            manifest.entries.push(entry);
        }
        if hash(encode(&manifest, 64 * 1024 * 1024)?.as_bytes()) != self.file_manifest_hash {
            return Err("削除対象の全体manifestが確認記録と一致しません".into());
        }
        if manifest.directory_scope()
            && (manifest.entries.len() > 1
                || manifest.entries.iter().any(|e| {
                    !e.directory
                        || e.path != format!("meetings/{}", manifest.meeting_id)
                        || e.proof.is_none()
                        || e.registered.is_some()
                }))
        {
            return Err("フォルダー削除の受付範囲が不正です".into());
        }
        Ok(manifest)
    }
}

// Share canonical observation validation, not a Prepared whole-meeting permit.
// Audio-only receipts must retain their own discriminator, policy and admission.
pub(super) fn validate_observations(
    db: &Connection,
    scope: &Scope,
    manifest: &Manifest,
) -> Result<(), String> {
    validate_observations_inner(db, scope, manifest, None)
}
// The audio snapshot supplies a bounded structural exception only. Its exact
// historical membership is still required by typed renewal/source loading;
// neither these observations nor an arbitrary serialized set grant unlink.
pub(super) fn validate_audio_observations(
    db: &Connection,
    scope: &Scope,
    manifest: &Manifest,
    long_audio: &files::LongAudioPaths,
) -> Result<(), String> {
    validate_observations_inner(db, scope, manifest, Some(long_audio))
}
fn validate_observations_inner(
    db: &Connection,
    scope: &Scope,
    manifest: &Manifest,
    long_audio: Option<&files::LongAudioPaths>,
) -> Result<(), String> {
    if manifest.version != 1 || !manifest.reservation_roots.is_empty() {
        return Err("新しい確認に削除予約ルートを採用しません".into());
    }
    let rows = manifest
        .entries
        .iter()
        .map(PathRow::from_entry)
        .collect::<Result<Vec<_>, _>>()?;
    let intent = Intent::from_parts(scope, manifest, &rows)?;
    intent.validate_observation_format(db)?;
    if intent.manifest_with_long_audio(&rows, long_audio)? != *manifest {
        return Err("保存するファイル観測が正規形式と一致しません".into());
    }
    Ok(())
}

// A saved observation can be inspected even when files changed. verify_live is
// mandatory before any future transition; loading is not deletion admission.
#[derive(Clone, Debug)]
pub(super) struct Prepared {
    operation: String,
    intent: Intent,
    manifest: Manifest,
    consent_at: i64,
}
impl Prepared {
    pub(super) fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub(super) fn scope(&self) -> &Scope {
        &self.intent.scope
    }
    pub(super) fn operation(&self) -> &str {
        &self.operation
    }
    pub(super) fn consent_at(&self) -> i64 {
        self.consent_at
    }
    pub(super) fn verify_metadata(&self, db: &Connection, progress: &str) -> Result<(), String> {
        let (meeting,json,sha,consent,state,saved,created,updated):(Option<String>,String,String,Option<i64>,String,String,i64,i64)=db.query_row("SELECT meeting_id,target_manifest_json,target_hash,consent_at,state,progress_json,created_at,updated_at FROM maintenance_operations WHERE id=?1 AND kind='delete_meeting'",params![self.operation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).map_err(|e|e.to_string())?;
        if meeting.as_deref() != Some(self.manifest.meeting_id.as_str())
            || json != encode(&self.intent, MAX_INTENT)?
            || sha != hash(json.as_bytes())
            || consent != Some(self.consent_at)
            || created != self.consent_at
            || updated < created
            || state != "installing"
            || saved != progress
        {
            return Err("削除の固定記録または進捗が変更されています".into());
        }
        Ok(())
    }
    pub(super) fn verify_saved(
        &self,
        db: &Connection,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        let saved = read_locked(db, &self.operation, check)?;
        self.matches_saved(&saved)
    }
    pub(super) fn matches_saved(&self, saved: &Self) -> Result<(), String> {
        if saved.operation != self.operation
            || saved.intent != self.intent
            || saved.manifest != self.manifest
            || saved.consent_at != self.consent_at
        {
            Err("削除の確認記録が変更されています".into())
        } else {
            Ok(())
        }
    }
    pub(super) fn verify_live(
        &self,
        storage: &Storage,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        cancel(check)?;
        let db = storage
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        self.verify_saved(&db, check)?;
        self.verify_locked(storage, &db, check)
    }
    pub(super) fn verify_locked(
        &self,
        storage: &Storage,
        db: &Connection,
        check: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if super::fence::other_pending(db, Some(&self.operation))? {
            return Err("別の未完了保存領域操作があります".into());
        }
        let capture = if self.manifest.directory_scope() {
            Census::capture_directory_locked
        } else {
            Census::capture_locked
        };
        let current = capture(
            storage,
            db,
            &self.intent.scope.meeting_id,
            &self.operation,
            check,
        )?;
        if !self.intent.scope.matches_current(current.scope())
            || !self.manifest.matches_current(current.manifest())
        {
            return Err("確認後にDB・ファイル・実体が変更されています。再確認してください".into());
        }
        Ok(())
    }
}
fn read_locked(
    db: &Connection,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    read_state(db, operation, ReadMode::Prepared, check)
}
enum ReadMode {
    Prepared,
    Kept,
    Removing,
    Database,
}
pub(super) fn read_database(
    db: &Connection,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    read_state(db, operation, ReadMode::Database, check)
}
pub(super) fn read_kept_database(
    db: &Connection,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    read_state(db, operation, ReadMode::Kept, check)
}
pub(super) fn read_removing(
    db: &Connection,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    read_state(db, operation, ReadMode::Removing, check)
}
fn read_state(
    db: &Connection,
    operation: &str,
    mode: ReadMode,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    read_frame(db, operation, mode, None, check)
}
// Shared metadata reader. A detached kept record is admitted only by an exact
// full-deletion proof, never by the ordinary Prepared/Database modes.
fn read_frame(
    db: &Connection,
    operation: &str,
    mode: ReadMode,
    supersession: Option<&super::audio_supersession::Proof>,
    check: &dyn Fn() -> bool,
) -> Result<Prepared, String> {
    let check = &|| check();
    cancel(check)?;
    if !uuid(operation) {
        return Err("削除操作の識別子が不正です".into());
    }
    let (meeting, json, expected_hash, consent, state, progress, created, updated): (Option<String>,Option<String>,String,Option<i64>,String,Option<String>,i64,i64) = db.query_row(
        "SELECT meeting_id,CASE WHEN length(CAST(target_manifest_json AS BLOB))<=65536 THEN target_manifest_json END,target_hash,consent_at,state,CASE WHEN length(CAST(progress_json AS BLOB))<=4096 THEN progress_json END,created_at,updated_at FROM maintenance_operations WHERE id=?1 AND kind='delete_meeting'",
        params![operation], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).map_err(|e| e.to_string())?;
    let json = json.ok_or("削除確認記録の容量上限を超えています")?;
    let progress = progress.ok_or("削除進捗の容量上限を超えています")?;
    if json.len() > MAX_INTENT
        || hash(json.as_bytes()) != expected_hash
        || consent.is_none_or(|s| s < 0)
        || !((state == "prepared" && progress == INITIAL_PROGRESS)
            || (matches!(mode, ReadMode::Kept)
                && state == "recovered"
                && progress == KEPT_PROGRESS)
            || (matches!(mode, ReadMode::Removing)
                && state == "installing"
                && progress.len() <= 4096)
            || (matches!(mode, ReadMode::Database)
                && matches!(state.as_str(), "cleanup" | "completed")
                && progress.len() <= 4096))
        || created < 0
        || updated < created
        || consent != Some(created)
        || (supersession.is_some()
            && (!matches!(mode, ReadMode::Kept)
                || state != "recovered"
                || progress != KEPT_PROGRESS))
    {
        return Err("未開始の削除確認記録を検証できません".into());
    }
    let intent: Intent = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    intent.validate(db)?;
    if !matches!(intent.file_header.version, 1 | 3)
        || !intent.file_header.reservation_roots.is_empty()
        || encode(&intent, MAX_INTENT)? != json
        || !match supersession {
            Some(proof) => {
                meeting.is_none()
                    && proof.authorizes_kept_meeting(operation, &intent.scope.meeting_id)
            }
            None => {
                meeting.as_deref() == Some(intent.scope.meeting_id.as_str())
                    || (matches!(mode, ReadMode::Database) && meeting.is_none())
            }
        }
    {
        return Err("削除の対象会議・固定確認記録が一致しません".into());
    }
    let rows = read_paths(db, operation, check)?;
    let manifest = intent.manifest(&rows)?;
    cancel(check)?;
    Ok(Prepared {
        operation: operation.into(),
        intent,
        manifest,
        consent_at: consent.unwrap(),
    })
}
pub(super) fn validate_kept_superseded(
    db: &Connection,
    operation: &str,
    proof: &super::audio_supersession::Proof,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    let saved = read_frame(db, operation, ReadMode::Kept, Some(proof), check)?;
    let (batch, error): (Option<String>, Option<String>) = db
        .query_row(
            "SELECT restore_batch_id,error_code FROM maintenance_operations WHERE id=?1",
            [operation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    if batch.is_some()
        || error.is_some()
        || !proof.matches_root(
            db,
            operation,
            &saved.scope().meeting_id,
            &saved.manifest().root,
            &saved.manifest().database,
        )?
    {
        return Err("引き継ぐ保持会議の状態・保存領域が一致しません".into());
    }
    cancel(check)
}
fn read_paths(
    db: &Connection,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Vec<PathRow>, String> {
    let mut q = db.prepare("SELECT relative_path,kind,size_bytes,content_hash,identity_json,identity_hash FROM maintenance_paths WHERE operation_id=?1 ORDER BY relative_path LIMIT 200001").map_err(|e| e.to_string())?;
    let mut query = q.query(params![operation]).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    while let Some(row) = query.next().map_err(|e| e.to_string())? {
        cancel(check)?;
        if rows.len() >= files::MAX_ENTRIES {
            return Err("削除対象件数が安全上限を超えています".into());
        }
        rows.push(PathRow {
            path: row.get(0).map_err(|e| e.to_string())?,
            kind: row.get(1).map_err(|e| e.to_string())?,
            size: row.get(2).map_err(|e| e.to_string())?,
            content_hash: row.get(3).map_err(|e| e.to_string())?,
            observation: row.get(4).map_err(|e| e.to_string())?,
            observation_hash: row.get(5).map_err(|e| e.to_string())?,
        });
    }
    Ok(rows)
}
pub(super) fn read(
    storage: &Storage,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    let db = storage
        .connection
        .lock()
        .map_err(|_| "DBロックを取得できません")?;
    // Never read a new path while cached SQLite still refers to the old DB.
    storage.managed_anchor.identity()?;
    if storage.restart_required() {
        return Err("旧保存先は停止済みです".into());
    }
    read_locked(&db, operation, check)
}

pub(super) fn read_keepable(
    storage: &Storage,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    let db = storage
        .connection
        .lock()
        .map_err(|_| "DBロックを取得できません")?;
    storage.managed_anchor.verify()?;
    read_state(&db, operation, ReadMode::Kept, check)
}

// Only a freshly verified in-memory Census may fix confirmation observations.
// The eventual controller must establish explicit user consent and exclusive
// admission before calling this. This helper itself exposes no IPC or unlink.
pub(super) fn prepare(
    storage: &Storage,
    operation: &str,
    confirmed: &Census,
    check: &impl Fn() -> bool,
) -> Result<Prepared, String> {
    prepare_inner(storage, operation, confirmed, check, &|_| {})
}
fn prepare_inner(
    storage: &Storage,
    operation: &str,
    confirmed: &Census,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<Prepared, String> {
    cancel(check)?;
    if !uuid(operation) {
        return Err("削除操作の識別子が不正です".into());
    }
    let rows = confirmed
        .manifest()
        .entries
        .iter()
        .map(PathRow::from_entry)
        .collect::<Result<Vec<_>, _>>()?;
    let intent = Intent::from_census(confirmed, &rows)?;
    let json = encode(&intent, MAX_INTENT)?;
    let mut db = storage
        .connection
        .lock()
        .map_err(|_| "DBロックを取得できません")?;
    if !db.is_autocommit() {
        return Err("削除確認のトランザクションが既に進行中です".into());
    }
    let mut writer = super::fence::write_fresh(storage, &mut db)?;
    let conn = writer.connection();
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    intent.validate(&tx)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM maintenance_operations WHERE id=?1",
            params![operation],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if existing.is_some() {
        let saved = read_locked(&tx, operation, check)?;
        if saved.intent != intent || saved.manifest != *confirmed.manifest() {
            return Err("同じ操作IDに別の削除対象を採用しません".into());
        }
        saved.verify_locked(storage, &tx, check)?;
        cancel(check)?;
        tx.commit().map_err(|e| e.to_string())?;
        storage.deletion_fence.arm(writer.connection_mut())?;
        return Ok(saved);
    }
    let pending = super::fence::other_pending(&tx, None)?;
    if pending {
        return Err("未完了の保存領域操作を確認・解決してから削除を確認してください".into());
    }
    let prepared = Prepared {
        operation: operation.into(),
        intent,
        manifest: confirmed.manifest().clone(),
        consent_at: now_ms()?,
    };
    prepared.verify_locked(storage, &tx, check)?;
    cancel(check)?;
    tx.execute("INSERT INTO maintenance_operations(id,meeting_id,kind,state,target_manifest_json,target_hash,consent_at,progress_json,created_at,updated_at) VALUES(?1,?2,'delete_meeting','prepared',?3,?4,?5,?6,?5,?5)",params![operation,prepared.intent.scope.meeting_id,json,hash(json.as_bytes()),prepared.consent_at,INITIAL_PROGRESS]).map_err(|e|e.to_string())?;
    event("intentStored");
    for row in rows {
        cancel(check)?;
        tx.execute("INSERT INTO maintenance_paths(operation_id,relative_path,kind,size_bytes,content_hash,identity_json,identity_hash) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![operation,row.path,row.kind,row.size,row.content_hash,row.observation,row.observation_hash]).map_err(|e|e.to_string())?;
        event("pathStored");
    }
    // Including the new intent in the DB hash would invalidate its own scope.
    // Only this exact operation is omitted; all earlier operation rows remain.
    prepared.verify_locked(storage, &tx, check)?;
    let saved = read_locked(&tx, operation, check)?;
    if saved.intent != prepared.intent || saved.manifest != prepared.manifest {
        return Err("削除確認の保存結果が一致しません".into());
    }
    cancel(check)?;
    event("beforeCommit");
    cancel(check)?;
    tx.commit().map_err(|e| e.to_string())?;
    storage.deletion_fence.arm(writer.connection_mut())?;
    event("committed");
    Ok(saved)
}

// Non-destructive resolution only while the durable receipt proves no file
// phase began. Stale live files need not be adopted or restored to keep them.
pub(super) fn keep_unstarted(
    storage: &Storage,
    confirmed: &Prepared,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    keep_inner(storage, confirmed, check, &|_| {})
}
fn keep_inner(
    storage: &Storage,
    confirmed: &Prepared,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<(), String> {
    cancel(check)?;
    let mut db = storage
        .connection
        .lock()
        .map_err(|_| "DBロックを取得できません")?;
    #[cfg(unix)]
    storage.managed_anchor.verify()?;
    let saved = read_state(&db, &confirmed.operation, ReadMode::Kept, check)?;
    confirmed.matches_saved(&saved)?;
    let state: String = db
        .query_row(
            "SELECT state FROM maintenance_operations WHERE id=?1",
            params![confirmed.operation],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if state == "recovered" {
        cancel(check)?;
        return Ok(());
    }
    let writer = super::fence::write_prepared(storage, &mut db, confirmed, check)?;
    let conn = writer.connection();
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    confirmed.verify_saved(&tx, check)?;
    cancel(check)?;
    if tx.execute("UPDATE maintenance_operations SET state='recovered',progress_json=?2,error_code=NULL,updated_at=?3 WHERE id=?1 AND kind='delete_meeting' AND state='prepared' AND progress_json=?4", params![confirmed.operation,KEPT_PROGRESS,now_ms()?.max(confirmed.consent_at),INITIAL_PROGRESS]).map_err(|e|e.to_string())? != 1 {
        return Err("未開始の削除記録を保持・中止できません".into());
    }
    event("updated");
    cancel(check)?;
    event("beforeCommit");
    cancel(check)?;
    tx.commit().map_err(|e| e.to_string())?;
    event("committed");
    drop(writer);
    Ok(())
}
#[cfg(test)]
pub(super) fn keep_observed(
    storage: &Storage,
    confirmed: &Prepared,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<(), String> {
    keep_inner(storage, confirmed, check, event)
}
#[cfg(test)]
pub(super) fn prepare_observed(
    storage: &Storage,
    operation: &str,
    confirmed: &Census,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<Prepared, String> {
    prepare_inner(storage, operation, confirmed, check, event)
}

#[cfg(test)]
mod observation_tests {
    use super::*;

    #[test]
    fn audio_observations_validate_without_admitting_whole_meeting_deletion() {
        let fixture = super::super::audio::tests::Fixture::new();
        let census =
            Census::capture_audio_unlocked(&fixture.storage, &fixture.meeting, &|| false).unwrap();
        let manifest = census.manifest();
        let scope = census.scope();
        let rows = manifest
            .entries
            .iter()
            .map(PathRow::from_entry)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let intent = Intent::from_parts(scope, manifest, &rows).unwrap();
        let db = fixture.storage.connection.lock().unwrap();
        assert_eq!(
            intent.validate(&db).unwrap_err(),
            "会議の削除記録は現行のフォルダー確認形式が必要です"
        );
        validate_observations(&db, scope, manifest).unwrap();
        let mut changed = manifest.clone();
        changed.database_scope_hash = "0".repeat(64);
        assert!(validate_observations(&db, scope, &changed).is_err());
        assert!(fixture.path.is_file());
    }

    /// 会議の削除を、フォルダーではなくファイルを1件ずつ確かめる形式で保存した記録。
    /// 製品の版が書いたことはない。どの段階の記録でも、対象に触れずに拒否する。
    #[test]
    fn saved_file_by_file_meeting_request_is_refused_at_every_stage() {
        use super::super::operations;
        let f = operations::test_support::Fixture::new();
        let never = crate::storage::test_support::never_cancelled;
        let census = Census::capture_audio_unlocked(&f.storage, &f.meeting, &never).unwrap();
        let rows = census
            .manifest()
            .entries
            .iter()
            .map(PathRow::from_entry)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows.len(), 3);
        let json = encode(&Intent::from_census(&census, &rows).unwrap(), MAX_INTENT).unwrap();
        for stage in [
            "prepared",
            "recovered",
            "installing",
            "cleanup",
            "completed",
        ] {
            let operation = uuid::Uuid::new_v4().to_string();
            {
                let db = f.storage.connection.lock().unwrap();
                db.execute("INSERT INTO maintenance_operations(id,meeting_id,kind,state,target_manifest_json,target_hash,consent_at,progress_json,created_at,updated_at) VALUES(?1,?2,'delete_meeting','prepared',?3,?4,1,?5,1,1)",params![operation,f.meeting,json,hash(json.as_bytes()),INITIAL_PROGRESS]).unwrap();
                for row in &rows {
                    db.execute("INSERT INTO maintenance_paths(operation_id,relative_path,kind,size_bytes,content_hash,identity_json,identity_hash) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![operation,row.path,row.kind,row.size,row.content_hash,row.observation,row.observation_hash]).unwrap();
                }
                let (progress, mode) = match stage {
                    "prepared" => (INITIAL_PROGRESS, ReadMode::Prepared),
                    "recovered" => (KEPT_PROGRESS, ReadMode::Kept),
                    "installing" => ("{}", ReadMode::Removing),
                    _ => ("{}", ReadMode::Database),
                };
                db.execute(
                    "UPDATE maintenance_operations SET state=?2,progress_json=?3 WHERE id=?1",
                    params![operation, stage, progress],
                )
                .unwrap();
                assert_eq!(
                    read_state(&db, &operation, mode, &never).unwrap_err(),
                    "会議の削除記録は現行のフォルダー確認形式が必要です",
                    "{stage}"
                );
            }
            assert!(
                operations::Prepared::pending(&f.storage, &operation, &never).is_err(),
                "{stage}"
            );
            assert_eq!(std::fs::read(&f.audio).unwrap(), b"TARGET");
            f.storage
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE maintenance_operations SET state='completed' WHERE id=?1",
                    [&operation],
                )
                .unwrap();
        }
    }
}
