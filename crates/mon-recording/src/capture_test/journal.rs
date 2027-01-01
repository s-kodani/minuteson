//! Durable ownership for one private test at a time. Never discover deletion
//! targets by scanning temporary filenames. A helper inherits only its run's
//! flock descriptor; parent death alone cannot authorize audio collection.
use super::records::{self, lease_name, payload_name, DATABASE_LIMIT, RECORD_LIMIT};
use super::Request;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod tests;

const LOCK_RETRY_TIMEOUT: Duration = Duration::from_millis(100);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(5);
pub(super) type Pending = records::Pending<Identity>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
    birth_seconds: u64,
    birth_nanos: u32,
}
impl Identity {
    fn read(metadata: &Metadata) -> Result<Self, String> {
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
            true,
        )
    }
    fn matches(&self, metadata: &Metadata) -> bool {
        Self::read(metadata).is_ok_and(|identity| identity == *self)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RootProof {
    schema_version: u8,
    path: PathBuf,
    directory: Identity,
    database: Identity,
    lock: Identity,
    certificate: Identity,
}
impl RootProof {
    fn same_persistent(&self, current: &Self) -> bool {
        self.schema_version == current.schema_version
            && self.path == current.path
            && self.directory.same_persistent(&current.directory)
            && self.database.same_persistent(&current.database)
            && self.lock.same_persistent(&current.lock)
            && self.certificate.same_persistent(&current.certificate)
    }

    fn check_files(&self, pin: &File, proof: &(String, String)) -> Result<(), String> {
        let file = open_at(pin, "root-proof.json", false, RECORD_LIMIT as u64)?;
        if !self.directory.matches(&directory(&self.path)?)
            || !self
                .directory
                .matches(&pin.metadata().map_err(|e| e.to_string())?)
            || !self.database.matches(&regular(
                &open_at(pin, "ownership.sqlite3", false, DATABASE_LIMIT)?,
                DATABASE_LIMIT,
            )?)
            || !self
                .lock
                .matches(&regular(&open_at(pin, "owner.lock", false, 0)?, 0)?)
            || !self
                .certificate
                .matches(&regular(&file, RECORD_LIMIT as u64)?)
            || certificate(&file)? != *proof
        {
            return Err("テスト所有台帳の保存先が変更されています".into());
        }
        Ok(())
    }
}
pub(super) struct Registry {
    root: PathBuf,
    pin: File,
    current: RootProof,
    saved_proof: (String, String),
    expected_schema: records::Schema,
    db: Mutex<Option<Connection>>,
    // Keep the registry lock until the SQLite connection is closed. It is
    // CLOEXEC, so the capture helper does not inherit this global owner.
    _lock: File,
}
impl Drop for Registry {
    fn drop(&mut self) {
        // A concurrent fork can temporarily retain a CLOEXEC duplicate of the
        // global description. Close SQLite first, then release this registry
        // lock explicitly. Unlike a run's capture lease it is never delegated
        // to a live writer, and must end with this registry's lifetime.
        let db = self.db.get_mut().unwrap_or_else(|error| error.into_inner());
        drop(db.take());
        unsafe {
            libc::flock(self._lock.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
pub(super) struct Area {
    registry: Arc<Registry>,
    record: Pending,
    directory_identity: Option<Identity>,
    lease_identity: Identity,
    // Closing, not LOCK_UN, relinquishes the parent's description: LOCK_UN
    // would incorrectly release a still-live helper's inherited flock too.
    lease: Mutex<Option<File>>,
}
pub(super) struct Quiet {
    registry: Arc<Registry>,
    run_id: String,
    lease: File,
}
impl Drop for Quiet {
    fn drop(&mut self) {
        // This fresh description was acquired only after all capture-writer
        // descriptions released their lock. Quiet is never delegated to a
        // helper. A concurrent pre-exec copy must not prolong collection
        // ownership after this guard ends. Do not unlock Area's writer lease.
        unsafe {
            libc::flock(self.lease.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
fn private(metadata: &Metadata) -> bool {
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
}
fn directory(path: &Path) -> Result<Metadata, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_dir()
        || !private(&metadata)
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("テスト所有領域の実体・権限が変更されています".into());
    }
    Ok(metadata)
}
fn regular(file: &File, maximum: u64) -> Result<Metadata, String> {
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file()
        || !private(&metadata)
        || metadata.nlink() != 1
        || metadata.len() > maximum
    {
        return Err("テスト所有ファイルの形式・権限・容量が不正です".into());
    }
    Ok(metadata)
}
fn open_at(pin: &File, name: &str, create: bool, maximum: u64) -> Result<File, String> {
    let name = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
    let fd = unsafe {
        libc::openat(
            pin.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDWR
                | libc::O_CLOEXEC
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | if create {
                    libc::O_CREAT | libc::O_EXCL
                } else {
                    0
                },
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    regular(&file, maximum)?;
    Ok(file)
}
fn try_lock(file: &File) -> io::Result<()> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn retry_lock(mut attempt: impl FnMut() -> io::Result<()>, timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let error = match attempt() {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => error,
            Err(error) => return Err(error),
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(error);
        }
        std::thread::sleep(remaining.min(LOCK_RETRY_INTERVAL));
        if Instant::now() >= deadline {
            return Err(error);
        }
    }
}
fn lock(file: &File, timeout: Duration) -> Result<(), String> {
    retry_lock(|| try_lock(file), timeout)
        .map_err(|error| format!("テストの所有または取得プロセスの終了が未確認です: {error}"))
}
fn certificate(file: &File) -> Result<(String, String), String> {
    regular(file, RECORD_LIMIT as u64)?;
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > RECORD_LIMIT {
        return Err("テスト所有証明が大きすぎます".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn payload_identity(path: &Path) -> Result<Option<Identity>, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
        Ok(_) => Identity::read(&directory(path)?).map(Some),
    }
}

impl Registry {
    pub(super) fn open(app_data: &Path) -> Result<Arc<Self>, String> {
        let parent = app_data.canonicalize().map_err(|e| e.to_string())?;
        let root = parent.join(mon_native::layout::CAPTURE_TESTS);
        let new = match std::fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error.to_string()),
        };
        let identity = Identity::read(&directory(&root)?)?;
        let pin = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&root)
            .map_err(|e| e.to_string())?;
        if !identity.matches(&pin.metadata().map_err(|e| e.to_string())?) {
            return Err("テスト所有領域の固定に失敗しました".into());
        }
        let owner = open_at(&pin, "owner.lock", new, 0)?;
        // After an abnormal exit, a child still awaiting exec can hold a
        // reference to the previous registry's lock.
        lock(
            &owner,
            if new {
                Duration::ZERO
            } else {
                LOCK_RETRY_TIMEOUT
            },
        )?;
        let file = open_at(&pin, "ownership.sqlite3", new, DATABASE_LIMIT)?;
        let mut certificate_file = open_at(&pin, "root-proof.json", new, RECORD_LIMIT as u64)?;
        let actual = RootProof {
            schema_version: 1,
            path: root.clone(),
            directory: identity,
            database: Identity::read(&file.metadata().map_err(|e| e.to_string())?)?,
            lock: Identity::read(&owner.metadata().map_err(|e| e.to_string())?)?,
            certificate: Identity::read(&certificate_file.metadata().map_err(|e| e.to_string())?)?,
        };
        let saved_proof = if new {
            let saved_proof = records::encode(&actual)?;
            let proof = serde_json::to_vec(&saved_proof).map_err(|e| e.to_string())?;
            if proof.len() > RECORD_LIMIT {
                return Err("テスト所有証明が大きすぎます".into());
            }
            certificate_file
                .write_all(&proof)
                .and_then(|_| certificate_file.sync_all())
                .map_err(|e| e.to_string())?;
            pin.sync_all().map_err(|e| e.to_string())?;
            saved_proof
        } else {
            let proof = certificate(&certificate_file)?;
            let saved: RootProof = records::decode(&proof.0, &proof.1)?;
            if !saved.same_persistent(&actual) {
                return Err(
                    "テスト所有証明と台帳の実体が一致しません。既存データを保持しています".into(),
                );
            }
            // 既存のアーカイブには触れず、受付済みの台帳を同じ場所で開く。
            proof
        };
        for name in ["ownership.sqlite3-wal", "ownership.sqlite3-shm"] {
            match std::fs::symlink_metadata(root.join(name)) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
                Ok(_) => return Err("テスト所有台帳に未対応の共有ファイルがあります".into()),
            }
        }
        match std::fs::symlink_metadata(root.join("ownership.sqlite3-journal")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
            Ok(_) => {
                open_at(&pin, "ownership.sqlite3-journal", false, DATABASE_LIMIT)?;
            }
        }
        if !new {
            use std::os::unix::fs::FileExt;
            let mut format = [0; 2];
            file.read_exact_at(&mut format, 18)
                .map_err(|e| e.to_string())?;
            if format != [1, 1] {
                return Err("テスト所有台帳の保存方式が変更されています".into());
            }
        }
        actual.check_files(&pin, &saved_proof)?;
        let db = Connection::open_with_flags(
            root.join("ownership.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|e| e.to_string())?;
        db.busy_timeout(std::time::Duration::from_secs(3))
            .map_err(|e| e.to_string())?;
        let mode: String = db
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        if mode != "delete" {
            return Err("テスト所有台帳の保存方式が変更されています".into());
        }
        db.execute_batch("PRAGMA synchronous=FULL;")
            .map_err(|e| e.to_string())?;
        if new {
            db.execute_batch(&format!("BEGIN IMMEDIATE; {}", records::create_sql()))
                .map_err(|e| e.to_string())?;
            records::insert_metadata(&db, &saved_proof)?;
            db.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            pin.sync_all().map_err(|e| e.to_string())?;
            File::open(&parent)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
        }
        let expected_schema = records::expected_schema()?;
        let registry = Arc::new(Self {
            root,
            pin,
            current: actual,
            saved_proof,
            expected_schema,
            db: Mutex::new(Some(db)),
            _lock: owner,
        });
        registry.with_db(|_| Ok(()))?;
        Ok(registry)
    }
    fn check_files(&self) -> Result<(), String> {
        self.current.check_files(&self.pin, &self.saved_proof)
    }
    fn with_db<T>(
        &self,
        action: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        self.check_files()?;
        let held = self.db.lock().map_err(|_| "テスト所有台帳のロック失敗")?;
        let db = held.as_ref().ok_or("テスト所有台帳は終了しています")?;
        if records::schema(db)? != self.expected_schema {
            return Err("テスト所有台帳の形式が変更されています".into());
        }
        if records::metadata(db)? != self.saved_proof {
            return Err("テスト所有台帳の実体が一致しません".into());
        }
        let result = action(db)?;
        self.check_files()?;
        Ok(result)
    }
    pub(super) fn allocate(self: &Arc<Self>, request: Request) -> Result<Area, String> {
        records::validate_request(&request)?;
        self.with_db(|db| {
            records::require_admissible(db, &request.run_id)?;
            let lease = open_at(&self.pin, &lease_name(&request.run_id), true, 0)?;
            lock(&lease, Duration::ZERO)?;
            let path = self.root.join(payload_name(&request.run_id));
            // No capture can start before this durable insert. A creation
            // interrupted before the insert may leave empty, unregistered
            // nodes; never adopt or erase them by filename on the next start.
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(|e| e.to_string())?;
            let mut record = Pending {
                schema_version: 1,
                directory: Identity::read(&directory(&path)?)?,
                lease: Identity::read(&regular(&lease, 0)?)?,
                request,
                proof_hash: String::new(),
            };
            File::open(&path)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
            lease.sync_all().map_err(|e| e.to_string())?;
            self.pin.sync_all().map_err(|e| e.to_string())?;
            records::insert(db, &mut record)?;
            Ok(Area {
                registry: self.clone(),
                directory_identity: Some(record.directory.clone()),
                lease_identity: record.lease.clone(),
                record,
                lease: Mutex::new(Some(lease)),
            })
        })
    }
    pub(super) fn pending(&self) -> Result<Vec<Pending>, String> {
        self.with_db(records::pending)
    }
    pub(super) fn restore(self: &Arc<Self>, record: Pending) -> Result<Area, String> {
        self.require_record(&record)?;
        let path = self.root.join(payload_name(&record.request.run_id));
        let directory_identity = payload_identity(&path)?;
        let lease = self.open_lease(&record.request.run_id)?;
        let lease_identity = Identity::read(&regular(&lease, 0)?)?;
        if directory_identity
            .as_ref()
            .is_some_and(|current| !record.directory.same_persistent(current))
            || !record.lease.same_persistent(&lease_identity)
        {
            return Err("テスト音声または取得の所有実体が変更されています".into());
        }
        let area = Area {
            registry: self.clone(),
            record,
            directory_identity,
            lease_identity,
            lease: Mutex::new(None),
        };
        area.check_payload()?;
        area.lease_file()?;
        self.check_files()?;
        Ok(area)
    }
    fn open_lease(&self, id: &str) -> Result<File, String> {
        open_at(&self.pin, &lease_name(id), false, 0)
    }
    fn require_record(&self, record: &Pending) -> Result<(), String> {
        self.with_db(|db| records::require_allocated(db, record))
    }
    pub(super) fn collect(self: &Arc<Self>, record: Pending) -> Result<(), String> {
        super::files::TestDirectory::recover_owned(self.restore(record)?)
    }
}
impl Area {
    pub(super) fn release_parent_lease(&self) {
        // Never LOCK_UN: a live helper or a pre-exec child can still retain
        // the shared description. Future forks need not inherit this copy.
        self.lease
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }
    pub(super) fn pin_directory(&self) -> Result<File, String> {
        self.check_record()?;
        self.check_payload()?;
        let pin = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.path())
            .map_err(|e| e.to_string())?;
        let metadata = pin.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_dir()
            || !private(&metadata)
            || !self
                .directory_identity
                .as_ref()
                .is_some_and(|identity| identity.matches(&metadata))
        {
            return Err("テスト音声の所有実体を固定できません".into());
        }
        self.check_payload()?;
        self.registry.check_files()?;
        Ok(pin)
    }
    pub(super) fn validate_directory(&self) -> Result<(), String> {
        self.check_record()?;
        self.check_payload()?;
        self.lease_file()?;
        Ok(())
    }
    pub(super) fn path(&self) -> PathBuf {
        self.registry
            .root
            .join(payload_name(&self.record.request.run_id))
    }
    fn check_record(&self) -> Result<(), String> {
        self.registry.require_record(&self.record)
    }
    fn check_payload(&self) -> Result<(), String> {
        if let Some(current) = payload_identity(&self.path())? {
            if self.directory_identity.as_ref() != Some(&current) {
                return Err("テスト音声の保存先が差し替えられています".into());
            }
        }
        Ok(())
    }
    fn lease_file(&self) -> Result<File, String> {
        let file = self.registry.open_lease(&self.record.request.run_id)?;
        self.require_lease(&file)?;
        Ok(file)
    }
    fn require_lease(&self, file: &File) -> Result<(), String> {
        if !self.lease_identity.matches(&regular(file, 0)?) {
            return Err("テスト取得の所有ファイルが変更されています".into());
        }
        Ok(())
    }
    // A restored allocation cannot spawn capture. Only a new allocation owns
    // the original locked description, and this copy survives exec explicitly.
    pub(super) fn inherit(&self, command: &mut Command) -> Result<i32, String> {
        self.check_record()?;
        self.check_payload()?;
        if !self.path().try_exists().map_err(|e| e.to_string())? {
            return Err("テスト音声の保存先がありません".into());
        }
        self.lease_file()?;
        let held = self
            .lease
            .lock()
            .map_err(|_| "テスト取得所有のロック失敗")?;
        let retained = held
            .as_ref()
            .ok_or("回復したテストを再録音することはできません")?
            .try_clone()
            .map_err(|e| e.to_string())?;
        self.require_lease(&retained)?;
        let fd = retained.as_raw_fd();
        unsafe {
            command.pre_exec(move || {
                let fd = retained.as_raw_fd();
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(fd)
    }
    pub(super) fn quiet(&self) -> Result<Quiet, String> {
        self.check_record()?;
        self.check_payload()?;
        // Never explicitly unlock the description shared with the helper.
        self.release_parent_lease();
        let file = self.lease_file()?;
        // An unrelated spawn can retain the close-on-exec writer
        // description briefly. Require a fresh exclusive lock on every try.
        lock(&file, LOCK_RETRY_TIMEOUT)?;
        let quiet = Quiet {
            registry: self.registry.clone(),
            run_id: self.record.request.run_id.clone(),
            lease: file,
        };
        // If either post-lock identity check fails, the same non-delegated
        // description must be released by Quiet, not just close one copy.
        self.check_payload()?;
        self.check_record()?;
        self.require_lease(&quiet.lease)?;
        self.lease_file()?;
        Ok(quiet)
    }
    pub(super) fn finish(&self, quiet: &Quiet) -> Result<(), String> {
        if !Arc::ptr_eq(&self.registry, &quiet.registry)
            || quiet.run_id != self.record.request.run_id
        {
            return Err("回収したテストの所有が一致しません".into());
        }
        self.require_lease(&quiet.lease)?;
        self.check_record()?;
        self.check_payload()?;
        self.lease_file()?;
        match std::fs::symlink_metadata(self.path()) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
            Ok(_) => return Err("テスト音声の回収が終わっていません".into()),
        }
        self.registry.pin.sync_all().map_err(|e| e.to_string())?;
        self.registry
            .with_db(|db| records::mark_removed(db, &self.record.request.run_id))
    }
}
