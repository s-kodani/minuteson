//! Persisted observations are parsed only behind the selected bootstrap's live
//! owned admission. They cannot recreate Source, Destination, or delete consent.
use super::*;
use crate::storage::deletion::fs::NativeProof as _;
use crate::storage::placement::HistoryAdmission;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SourceFacts {
    version: u32,
    source_root: PathBuf,
    native_hash: String,
    root: fs::Identity,
    database: fs::Identity,
    models_root: PathBuf,
    models_identity: Option<fs::Identity>,
    schema_hash: String,
    records: Vec<Record>,
    directories: Vec<super::super::Directory>,
    historical_directories: Vec<super::super::HistoricalDirectory>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DestinationFacts {
    version: u32,
    operation: String,
    native_hash: String,
    target_root: PathBuf,
    root: fs::Identity,
    database: fs::Identity,
    directories: Vec<BoundDirectory>,
    historical_directories: Vec<BoundDirectory>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    version: u32,
    native_manifest_hash: String,
    history: serde_json::Value,
    deletion_history: Option<serde_json::Value>,
    flac_history: Option<serde_json::Value>,
    wav_history: Option<serde_json::Value>,
    excluded_area: String,
}
fn matches_destination(saved: &fs::Identity, current: &fs::Identity) -> bool {
    if cfg!(target_os = "macos") {
        saved.same_persistent(current)
    } else {
        saved == current
    }
}

fn sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn relative(path: &str) -> bool {
    path.len() <= 1024
        && !path.contains(['\\', '\0'])
        && matches!(path.split('/').next(), Some("meetings" | "temp"))
        && path
            .split('/')
            .all(|p| !p.is_empty() && !matches!(p, "." | ".."))
}
fn record_valid(record: &Record, version: u32) -> bool {
    uuid::Uuid::parse_str(&record.operation_id)
        .is_ok_and(|id| id.to_string() == record.operation_id)
        && sha(&record.target_hash)
        && sha(&record.row_hash)
        && sha(&record.paths_hash)
        && record.path_count <= MAX_PATHS
        && record.historical_roots.len() <= MAX_ROOTS_PER_RECORD
        && version == 4
        && sha(&record.immutable_hash)
        && matches!(
            (
                record.kind.as_str(),
                record.state.as_str(),
                record.validation.as_str(),
            ),
            ("delete_meeting", "recovered", "keptMeeting")
                | ("delete_assets", "recovered", "keptAudio" | "keptModel")
                | (
                    "delete_meeting",
                    "completed",
                    "completedMeeting" | "meetingReconfirmation"
                )
                | (
                    "delete_assets",
                    "completed",
                    "completedAudio"
                        | "restoredAudioUnavailable"
                        | "audioHistorySupersession"
                        | "completedModel"
                        | "modelReconfirmation"
                        | "audioRemainingReconfirmation",
                )
        )
}
fn records(db: &Connection, source: &SourceFacts) -> Result<(), String> {
    if source.version != 4
        || source
            .records
            .iter()
            .any(|record| !record_valid(record, source.version))
    {
        return Err("削除履歴は現行の照合ハッシュ付き形式である必要があります".into());
    }
    database::verify_history_schema_hash(db, &source.schema_hash)?;
    let (count, bytes): (i64,i64) = db.query_row("SELECT count(*),coalesce(sum(length(CAST(target_manifest_json AS BLOB))+length(CAST(progress_json AS BLOB))+512),0) FROM maintenance_operations WHERE kind IN ('delete_meeting','delete_assets')", [], |r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|e.to_string())?;
    let (count_paths, bytes_paths): (i64,i64) = db.query_row("SELECT count(*),coalesce(sum(length(CAST(p.relative_path AS BLOB))+coalesce(length(CAST(p.identity_json AS BLOB)),0)+256),0) FROM maintenance_paths p JOIN maintenance_operations m ON m.id=p.operation_id WHERE m.kind IN ('delete_meeting','delete_assets')",[],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|e.to_string())?;
    if !(0..=MAX_OPERATIONS as i64).contains(&count)
        || !(0..=MAX_BYTES as i64).contains(&bytes)
        || !(0..=MAX_PATHS as i64).contains(&count_paths)
        || !(0..=MAX_BYTES as i64).contains(&bytes_paths)
        || bytes + bytes_paths > MAX_BYTES as i64
    {
        return Err("承認済みの削除履歴が安全上限を超えています".into());
    }
    // Other meetings can legitimately add receipts after startup. Only the
    // original, admitted records receive a historical-identity correspondence.
    for expected in &source.records {
        let row = db.query_row("SELECT rowid,id,meeting_id,kind,state,restore_batch_id,target_manifest_json,target_hash,consent_at,progress_json,error_code,created_at,updated_at FROM maintenance_operations WHERE id=?1 AND length(CAST(target_manifest_json AS BLOB))+length(CAST(progress_json AS BLOB))+512<=67108864", [&expected.operation_id], operation_row).map_err(|e|e.to_string())?;
        let fixed = super::super::immutable_hash(&row)? == expected.immutable_hash;
        if !fixed
            || row.3 != expected.kind
            || row.4 != expected.state
            || row.7 != expected.target_hash
            || paths(db, &row.1, &|| false)? != (expected.path_count, expected.paths_hash.clone())
        {
            return Err("承認済みの元の削除要求・対象が変更・欠落しています".into());
        }
    }
    Ok(())
}

pub(in crate::storage) fn admitted_history(
    admission: &dyn HistoryAdmission,
) -> Result<Option<Arc<Aliases>>, String> {
    admission.verify()?;
    let saved = admission.control()?;
    if saved.len() > MAX_BYTES
        || mon_core::hash::sha256_hex(saved.as_bytes()) != admission.control_hash()
    {
        return Err("承認済み制御記録の容量・SHAが一致しません".into());
    }
    let control: Control = serde_json::from_str(&saved).map_err(|e| e.to_string())?;
    if control.native_manifest_hash != admission.native_hash()
        || !sha(&control.native_manifest_hash)
        || !control.history.is_object()
        || control.excluded_area.is_empty()
        || control.excluded_area.len() > 255
    {
        return Err("承認済み制御記録の対象が不正です".into());
    }
    crate::storage::backup::relocation::control::verify_registry_image(
        admission.root(),
        &admission.root().join(".mon-scratch.sqlite3"),
        admission.operation(),
        admission.native_hash(),
        admission.control_hash(),
    )?;
    let root = fs::Directory::root(admission.root())?;
    let held_registry = root.regular(".mon-scratch.sqlite3")?;
    let registry = Connection::open_with_flags(
        admission.root().join(".mon-scratch.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|e| e.to_string())?;
    registry
        .execute_batch("PRAGMA query_only=ON;")
        .map_err(|e| e.to_string())?;
    let local_json: String = registry.query_row("SELECT local_json FROM relocation_history WHERE operation_id=?1 AND length(CAST(local_json AS BLOB))<=67108864",[admission.operation()],|r|r.get(0)).map_err(|e|e.to_string())?;
    let local: serde_json::Value = serde_json::from_str(&local_json).map_err(|e| e.to_string())?;
    let Some(facts) = control.deletion_history else {
        if control.version
            != if control.wav_history.is_some() {
                6
            } else if control.flac_history.is_some() {
                5
            } else {
                3
            }
            || local.get("deletion_history").is_some()
            || local.get("deletion_binding").is_some()
        {
            return Err("削除履歴のない承認へ未知の履歴対応を採用しません".into());
        }
        root.verify_file(".mon-scratch.sqlite3", &held_registry)?;
        admission.verify()?;
        verify_registry_unchanged(admission, &registry, &local_json)?;
        return Ok(None);
    };
    if control.version
        != if control.wav_history.is_some() {
            6
        } else if control.flac_history.is_some() {
            5
        } else {
            4
        }
        || facts.is_null()
        || local.get("deletion_history") != Some(&facts)
    {
        return Err("移動由来の削除履歴が元の制御記録と一致しません".into());
    }
    let source: SourceFacts = serde_json::from_value(facts).map_err(|e| e.to_string())?;
    #[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
    let source = {
        let mut source = source;
        if let Some(identity) = &mut source.models_identity {
            crate::storage::test_support::relocation_identity::perturb(
                "models",
                &mut identity.device,
                &mut identity.inode,
            );
        }
        source
    };
    let mut destination: DestinationFacts = serde_json::from_value(
        local
            .get("deletion_binding")
            .ok_or("削除履歴の所有対応がありません")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    #[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
    crate::storage::test_support::relocation_identity::perturb(
        "deletion",
        &mut destination.root.device,
        &mut destination.root.inode,
    );
    source.root.validate(true)?;
    source.database.validate(false)?;
    destination.root.validate(true)?;
    destination.database.validate(false)?;
    let (path, root_id, db_id) = admission.source();
    let anchor = fs::RootAnchor::bind(fs::RootAnchor::directory(admission.root())?)?;
    let current = anchor.identity()?;
    root.verify_identity(&current.0)?;
    if source.version != 4
        || source.source_root != path
        || source.root.registered()? != root_id
        || source.database.registered()? != db_id
        || source.native_hash != admission.native_hash()
        || !sha(&source.schema_hash)
        || source.models_root != admission.models_root()
        || source.records.is_empty()
        || source.records.len() > MAX_OPERATIONS
        || source.directories.len() > MAX_PATHS
        || source.historical_directories.len() > MAX_PATHS
        || source.directories.len()
            + source.historical_directories.len()
            + source
                .records
                .iter()
                .map(|r| r.historical_roots.len())
                .sum::<usize>()
            > MAX_PATHS
        || source
            .records
            .windows(2)
            .any(|r| r[0].operation_id >= r[1].operation_id)
        || source
            .records
            .iter()
            .any(|r| !record_valid(r, source.version))
        || source.records.iter().map(|r| r.path_count).sum::<usize>() > MAX_PATHS
        || destination.version != 3
        || destination.operation != admission.operation()
        || destination.native_hash != admission.native_hash()
        || destination.target_root != admission.root()
        || !matches_destination(&destination.root, &current.0)
        || !matches_destination(&destination.database, &current.1)
        || destination.database.registered()? != admission.owned_path("meetings.sqlite3", false)?
        || destination.directories.len() != source.directories.len()
        || destination.historical_directories.len() != source.historical_directories.len()
    {
        return Err("承認済みの削除履歴・元領域・コピー先が一致しません".into());
    }
    for record in &source.records {
        let mut previous = None;
        for root in &record.historical_roots {
            root.root.validate(true)?;
            root.database.validate(false)?;
            let key = super::super::root_key(root)?;
            if (&root.root, &root.database) == (&source.root, &source.database)
                || previous.as_ref().is_some_and(|p| p >= &key)
            {
                return Err("再移動の領域・DB履歴が重複または順序不正です".into());
            }
            previous = Some(key);
        }
    }
    let has_models = source.records.iter().any(|r| {
        matches!(
            r.validation.as_str(),
            "keptModel" | "completedModel" | "modelReconfirmation"
        )
    });
    if has_models != source.models_identity.is_some() {
        return Err("承認済みモデル領域の実体記録が欠落しています".into());
    }
    let models = if let Some(expected) = &source.models_identity {
        expected.validate(true)?;
        let directory = fs::Directory::root(admission.models_root())?;
        if !matches_destination(expected, &directory.identity) {
            return Err("承認済みのモデル削除履歴の保存先が一致しません".into());
        }
        Some(directory)
    } else {
        None
    };
    if source
        .directories
        .windows(2)
        .any(|d| d[0].relative_path >= d[1].relative_path)
    {
        return Err("承認済み親フォルダーの順序が不正です".into());
    }
    for (original, copied) in source.directories.iter().zip(&destination.directories) {
        original.identity.validate(true)?;
        copied.original.validate(true)?;
        copied.copied.validate(true)?;
        if !relative(&original.relative_path)
            || copied.relative_path != original.relative_path
            || copied.original != original.identity
            || copied.copied.registered()? != admission.owned_directory(&copied.relative_path)?
        {
            return Err("履歴の親フォルダーを配置台帳の所有実体へ対応付けられません".into());
        }
    }
    let actual: BTreeMap<_, _> = source
        .directories
        .iter()
        .map(|d| (d.relative_path.as_str(), &d.identity))
        .collect();
    let mut previous = None;
    for (history, bound) in source
        .historical_directories
        .iter()
        .zip(&destination.historical_directories)
    {
        history.historical.validate(true)?;
        history.current.validate(true)?;
        bound.original.validate(true)?;
        bound.copied.validate(true)?;
        let key = (
            history.relative_path.clone(),
            super::super::identity_key(&history.historical)?,
        );
        if !relative(&history.relative_path)
            || history.historical == history.current
            || previous.as_ref().is_some_and(|p| p >= &key)
            || actual.get(history.relative_path.as_str()) != Some(&&history.current)
            || bound.relative_path != history.relative_path
            || bound.original != history.historical
            || bound.copied.registered()? != admission.owned_directory(&history.relative_path)?
        {
            return Err("再移動の過去の親実体と今回の所有コピーが一致しません".into());
        }
        previous = Some(key);
    }
    // 台帳との照合が済んだ、配置先と同じボリュームの親証拠をメモリ上で束縛する。
    // 過去の削除記録と台帳は保持し、実際に参照する親は現在の番号でも完全一致を要求する。
    if cfg!(target_os = "macos") {
        for directory in destination
            .directories
            .iter_mut()
            .chain(&mut destination.historical_directories)
        {
            if directory.copied.device == destination.root.device {
                directory.copied.device = current.0.device;
            }
        }
    }
    let aliases = Arc::new(Aliases {
        target: destination.target_root,
        original: (source.root.clone(), source.database.clone()),
        current,
        records: source
            .records
            .iter()
            .map(|r| (r.operation_id.clone(), r.clone()))
            .collect(),
        directories: directory_index(destination.directories, destination.historical_directories)?,
        #[cfg(target_os = "macos")]
        models: models
            .as_ref()
            .map(|directory| (source.models_root.clone(), directory.identity.clone())),
        cold: true,
    });
    let mut anchor = anchor.with_inspection_history(aliases.clone())?;
    anchor.seal_controls()?;
    let db = inspection_database(&anchor, admission.root(), &|| admission.read_snapshot())?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA query_only=ON;")
        .map_err(|e| e.to_string())?;
    anchor.verify()?;
    records(&db, &source)?;
    db.verify()?;
    for record in &source.records {
        match record.validation.as_str() {
            "keptMeeting" => super::super::super::audio_supersession::inspect_kept_meeting(
                &db,
                &anchor,
                &record.operation_id,
                &|| false,
            )?,
            "keptAudio" => super::super::super::audio_supersession::inspect_kept(
                &db,
                &anchor,
                &record.operation_id,
                &|| false,
            )?,
            "keptModel" => super::super::super::models::intent::read(&db, &record.operation_id)?
                .verify_kept_history_anchor(&db, &anchor, admission.models_root())?,
            _ => {}
        }
    }
    // Reappearance/inspection trouble is handled by the normal startup TEMP
    // fence. No files, consent, canonical rows or attention hints are written here.
    records(&db, &source)?;
    db.finish()?;
    anchor.verify()?;
    if let Some(directory) = models {
        directory.verify()?;
    }
    root.verify_file(".mon-scratch.sqlite3", &held_registry)?;
    admission.verify()?;
    if admission.control()? != saved {
        return Err("起動検査中に元の制御記録が変更されています".into());
    }
    verify_registry_unchanged(admission, &registry, &local_json)?;
    Ok(Some(aliases))
}

#[cfg(test)]
fn synthetic_aliases() -> Aliases {
    let identity = fs::Identity {
        device: 1,
        inode: 2,
        birth_seconds: 3,
        birth_nanos: 4,
        mode: 0o040700,
    };
    let path = PathBuf::from(crate::storage::test_support::absolute("/relocated"));
    Aliases {
        target: path,
        original: (identity.clone(), identity.clone()),
        current: (identity.clone(), identity.clone()),
        records: BTreeMap::new(),
        directories: BTreeMap::new(),
        #[cfg(target_os = "macos")]
        models: None,
        cold: true,
    }
}

#[cfg(test)]
#[test]
fn deletion_relocation_anchor_rejects_a_device_change_after_admission() {
    let aliases = synthetic_aliases();
    assert!(aliases
        .verify_anchor(&aliases.target, &aliases.current)
        .is_ok());
    let mut changed = aliases.current.clone();
    changed.0.device ^= 1;
    assert!(aliases.verify_anchor(&aliases.target, &changed).is_err());
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn model_relocation_anchor_rejects_a_device_change_after_admission() {
    let mut aliases = synthetic_aliases();
    let path = PathBuf::from("/models");
    let current = aliases.current.0.clone();
    aliases.models = Some((path.clone(), current.clone()));
    aliases.records.insert(
        "model".into(),
        Record {
            operation_id: "model".into(),
            kind: "delete_assets".into(),
            state: "recovered".into(),
            validation: "keptModel".into(),
            target_hash: String::new(),
            row_hash: String::new(),
            path_count: 0,
            paths_hash: String::new(),
            immutable_hash: String::new(),
            historical_roots: Vec::new(),
        },
    );
    let mut saved = current.clone();
    saved.device ^= 1;
    assert!(aliases
        .verify_models_directory("model", &path, &saved, &current)
        .unwrap());
    assert!(aliases
        .verify_models_directory("model", &path, &saved, &saved)
        .is_err());
}

struct InspectionDatabase {
    db: Connection,
    root: fs::Directory,
    files: Vec<(String, std::fs::File, fs::Proof)>,
    snapshot: Option<crate::storage::read_cache::Snapshot>,
}
impl std::ops::Deref for InspectionDatabase {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db
    }
}
fn verify_inspection_files(
    root: &fs::Directory,
    files: &[(String, std::fs::File, fs::Proof)],
) -> Result<(), String> {
    for (name, file, proof) in files {
        root.verify_file(name, file)?;
        if fs::Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)?
            != *proof
        {
            return Err("削除履歴の読取中にDB・WAL・共有ファイルが変更されています".into());
        }
    }
    root.verify()
}
impl InspectionDatabase {
    fn verify(&self) -> Result<(), String> {
        verify_inspection_files(&self.root, &self.files)
    }
    fn finish(self) -> Result<(), String> {
        self.verify()?;
        let Self {
            db,
            root,
            files,
            snapshot,
        } = self;
        db.close().map_err(|(_, e)| e.to_string())?;
        verify_inspection_files(&root, &files)?;
        drop(snapshot);
        Ok(())
    }
}

// immutable is used ONLY when all controls are absent. Existing SHM is read-
// only. WAL without SHM is copied from held descriptors into a private snapshot,
// where SQLite may construct its index. This snapshot grants no root/admission
// authority. Held full proofs reject concurrent changes to the actual files.
fn inspection_database(
    anchor: &fs::RootAnchor,
    path: &Path,
    create: &dyn Fn() -> Result<crate::storage::read_cache::Snapshot, String>,
) -> Result<InspectionDatabase, String> {
    inspection_database_inner(anchor, path, create, false)
}

// Startup rebinding always reads an owned copy, including when SHM exists.
// No rejected source DB or WAL is opened by SQLite or changed by inspection.
pub(in crate::storage) fn inspect_rebinding<T>(
    path: &Path,
    cache: &Path,
    inspect: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    let mut anchor = fs::RootAnchor::bind(fs::RootAnchor::directory(path)?)?;
    anchor.seal_controls()?;
    let db = inspection_database_inner(
        &anchor,
        path,
        &|| crate::storage::read_cache::Snapshot::create(cache),
        true,
    )?;
    db.execute_batch("PRAGMA foreign_keys=ON;")
        .map_err(|e| e.to_string())?;
    let value = inspect(&db)?;
    db.finish()?;
    anchor.verify()?;
    Ok(value)
}

fn inspection_database_inner(
    anchor: &fs::RootAnchor,
    path: &Path,
    create: &dyn Fn() -> Result<crate::storage::read_cache::Snapshot, String>,
    force_copy: bool,
) -> Result<InspectionDatabase, String> {
    #[cfg(windows)]
    use mon_native::windows_io::OsStrExt;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    anchor.verify()?;
    let root = anchor.directory_ref()?;
    let wal = root
        .optional_kind(mon_native::layout::DATABASE_WAL)?
        .is_some();
    let shm = root
        .optional_kind(mon_native::layout::DATABASE_SHM)?
        .is_some();
    if root
        .optional_kind(mon_native::layout::DATABASE_JOURNAL)?
        .is_some()
        || (!wal && shm)
    {
        return Err(
            "削除履歴の読取前にDB制御ファイルの回復確認が必要です。元のファイルを保持します".into(),
        );
    }
    let owned_root = fs::Directory::root(path)?;
    owned_root.verify_identity(&root.identity)?;
    let mut files = Vec::new();
    for name in [
        "meetings.sqlite3",
        mon_native::layout::DATABASE_WAL,
        mon_native::layout::DATABASE_SHM,
    ] {
        if owned_root.optional_kind(name)?.is_some() {
            let file = owned_root.regular(name)?;
            let proof =
                fs::Proof::read(&crate::native_fs::metadata(&file).map_err(|e| e.to_string())?)?;
            proof.validate(false)?;
            files.push((name.into(), file, proof));
        }
    }
    let snapshot = if force_copy || (wal && !shm) {
        Some(private_wal_snapshot(&owned_root, &files, create)?)
    } else {
        None
    };
    // 読み書きで開くとSQLiteがWALを作る。`-shm` と同じように、先に台帳へ登録して
    // 作り、途中で終了しても次の起動で写しを回収できるようにする。
    if let Some(snapshot) = snapshot.as_ref().filter(|_| force_copy && !wal) {
        snapshot.create_file(mon_native::layout::DATABASE_WAL)?;
    }
    let reading_root = match &snapshot {
        Some(snapshot) => snapshot.path().canonicalize().map_err(|e| e.to_string())?,
        None => path.to_owned(),
    };
    let path = reading_root.join("meetings.sqlite3");
    let encoded = path
        .as_os_str()
        .as_bytes()
        .iter()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    // SQLiteは読み取り専用の接続ではCHECK制約を検査しない。整合性を検査する
    // 写し（`force_copy`）は使い捨てなので、読み書きで開いて全部を検査する。
    let (mode, access) = if force_copy {
        ("rw", OpenFlags::SQLITE_OPEN_READ_WRITE)
    } else {
        ("ro", OpenFlags::SQLITE_OPEN_READ_ONLY)
    };
    let option = match (wal, shm, snapshot.is_some()) {
        _ if force_copy => "",
        (true, _, true) => "",
        (true, true, false) => "readonly_shm=1",
        (true, false, false) => "",
        _ => "immutable=1",
    };
    let db = Connection::open_with_flags(
        format!("file:{encoded}?mode={mode}&{option}"),
        access | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| e.to_string())?;
    db.execute_batch("PRAGMA query_only=ON;")
        .map_err(|e| e.to_string())?;
    anchor.verify()?;
    let inspected = InspectionDatabase {
        db,
        root: owned_root,
        files,
        snapshot,
    };
    inspected.verify()?;
    Ok(inspected)
}

fn private_wal_snapshot(
    root: &fs::Directory,
    files: &[(String, std::fs::File, fs::Proof)],
    create: &dyn Fn() -> Result<crate::storage::read_cache::Snapshot, String>,
) -> Result<crate::storage::read_cache::Snapshot, String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    verify_inspection_files(root, files)?;
    let bytes = files.iter().try_fold(0u64, |sum, (_, _, p)| {
        sum.checked_add(p.size)
            .ok_or("読取用コピーの容量が範囲外です")
    })?;
    let needed = bytes
        .checked_mul(2)
        .and_then(|n| n.checked_add(64 * 1024 * 1024))
        .ok_or("読取用コピーの容量が範囲外です")?;
    let snapshot = create()?;
    if crate::audio_import::available_bytes(snapshot.path())? < needed {
        return Err(
            "削除履歴の非破壊読取に必要な一時容量がありません。元のDB・WALを保持します".into(),
        );
    }
    for (name, source, proof) in files {
        if name == mon_native::layout::DATABASE_SHM {
            continue;
        }
        if !matches!(
            name.as_str(),
            "meetings.sqlite3" | mon_native::layout::DATABASE_WAL
        ) {
            return Err("読取用コピーへ未知の制御ファイルを採用しません".into());
        }
        root.verify_file(name, source)?;
        let mut input = source.try_clone().map_err(|e| e.to_string())?;
        input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut output = snapshot.create_file(name)?;
        #[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
        if name == "meetings.sqlite3" {
            read_copy_checkpoint("database_registered", snapshot.path());
        }
        let mut input = input.take(
            proof
                .size
                .checked_add(1)
                .ok_or("読取用コピーの容量が範囲外です")?,
        );
        let mut copied = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let count = input.read(&mut buffer).map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            output
                .write_all(&buffer[..count])
                .map_err(|e| e.to_string())?;
            copied = copied
                .checked_add(count as u64)
                .ok_or("読取用コピーの容量が範囲外です")?;
            #[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
            if name == "meetings.sqlite3" {
                read_copy_checkpoint("database_chunk", snapshot.path());
            }
        }
        if copied != proof.size {
            return Err("読取用コピー中にDB・WALの容量が変更されています".into());
        }
        crate::native_fs::sync_handle(&output).map_err(|e| e.to_string())?;
        verify_inspection_files(root, files)?;
    }
    #[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
    read_copy_checkpoint("wal_copied", snapshot.path());
    // SQLite may rebuild the WAL index, but only inside the owned copy. Record
    // its empty inode before SQLite can write any shared-memory payload.
    snapshot
        .create_file(mon_native::layout::DATABASE_SHM)?
        .sync_all()
        .map_err(|e| e.to_string())?;
    #[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
    read_copy_checkpoint("index_registered", snapshot.path());
    verify_inspection_files(root, files)?;
    Ok(snapshot)
}

#[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
fn read_copy_checkpoint(label: &str, path: &Path) {
    if std::env::var("MON_SYNTHETIC_READ_COPY_CHECKPOINT")
        .ok()
        .as_deref()
        != Some(label)
    {
        return;
    }
    let marker = std::env::var_os("MON_SYNTHETIC_READ_COPY_READY").expect("owned ready marker");
    publish_read_copy_ready(Path::new(&marker), path, || {}).unwrap();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

#[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
fn publish_read_copy_ready(
    marker: &Path,
    path: &Path,
    before_publish: impl FnOnce(),
) -> std::io::Result<()> {
    use std::io::Write;
    let parent = marker
        .parent()
        .ok_or_else(|| std::io::Error::other("marker parent missing"))?;
    let mut ready = tempfile::Builder::new()
        .prefix(".read-ready-")
        .tempfile_in(parent)?;
    ready.write_all(path.as_os_str().as_encoded_bytes())?;
    ready.as_file().sync_all()?;
    before_publish();
    // A parent observing the marker must see the complete path, not the empty
    // create_new/write gap. Never overwrite even an unexpected fixture marker.
    ready
        .persist_noclobber(marker)
        .map_err(|error| error.error)?;
    std::fs::File::open(parent)?.sync_all()
}

fn verify_registry_unchanged(
    admission: &dyn HistoryAdmission,
    registry: &Connection,
    expected: &str,
) -> Result<(), String> {
    crate::storage::backup::relocation::control::verify_registry_image(
        admission.root(),
        &admission.root().join(".mon-scratch.sqlite3"),
        admission.operation(),
        admission.native_hash(),
        admission.control_hash(),
    )?;
    let current: String = registry.query_row("SELECT local_json FROM relocation_history WHERE operation_id=?1 AND length(CAST(local_json AS BLOB))<=67108864",[admission.operation()],|r|r.get(0)).map_err(|e|e.to_string())?;
    if current != expected {
        return Err("起動検査中に削除履歴の所有対応が変更されています".into());
    }
    admission.verify()
}

// Bodies stay in this module so they can use the private admission reader.
// Desktop tests on macOS call them after installing the real controller.
#[cfg(all(feature = "test-support", target_os = "macos"))]
#[path = "../../../../storage_integration_tests/retained/deletion/relocation/receiver/startup_admission_tests.rs"]
pub mod tests;
