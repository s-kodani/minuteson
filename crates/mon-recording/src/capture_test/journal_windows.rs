//! Windows ownership is local v1 evidence. A deny-sharing file description is
//! inherited as the helper's stdin; collection cannot open it until every
//! writer handle closes, including after the parent process exits.
use super::records::{self, lease_name, payload_name, DATABASE_LIMIT};
use super::Request;
use mon_native::{fs, windows_files as win};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
fn private(file: &File, directory: bool) -> Result<win::Identity, String> {
    let m = fs::metadata(file).map_err(|e| e.to_string())?;
    if m.is_dir() != directory
        || m.uid() != win::current_owner()?
        || m.mode() & 0o077 != 0
        || (!directory && (!m.is_file() || m.nlink() != 1))
    {
        return Err("テスト所有対象の実体・権限が不正です".into());
    }
    win::Identity::file(file)
}
fn open(path: &Path, new: bool, exclusive: bool) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(new)
        .share_mode(if exclusive { 0 } else { 7 })
        .custom_flags(0x00200000)
        .open(path)
        .map_err(|e| {
            format!(
                "テスト取得の所有を確認できません。取得中または共有ロック中の音声を保持します: {e}"
            )
        })?;
    // New files inherit the already verified private directory DACL. A second
    // open would conflict with the writer's intentional deny-sharing lease.
    private(&file, false)?;
    Ok(file)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RootProof {
    schema_version: u8,
    path: PathBuf,
    directory: win::Identity,
    database: win::Identity,
    lock: win::Identity,
}
pub(super) type Pending = records::Pending<win::Identity>;
pub(super) struct Registry {
    root: PathBuf,
    pin: File,
    proof: RootProof,
    db: Mutex<Connection>,
    _lock: File,
}
pub(super) struct Area {
    registry: Arc<Registry>,
    record: Pending,
    lease: Mutex<Option<File>>,
}
pub(super) struct Quiet {
    registry: Arc<Registry>,
    run: String,
    lease: File,
}
impl Registry {
    pub(super) fn open(app_data: &Path) -> Result<Arc<Self>, String> {
        let root = app_data.join(mon_native::layout::CAPTURE_TESTS_WINDOWS);
        let fresh = match std::fs::create_dir(&root) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e.to_string()),
        };
        if fresh {
            win::set_private(&root)?;
        }
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        win::local_ntfs(&root)?;
        let pin = win::directory(&root)?;
        let directory = private(&pin, true)?;
        let lock = open(&root.join("registry.lock"), fresh, true)?;
        let database = root.join("ownership.sqlite3");
        if fresh {
            let file = open(&database, true, false)?;
            file.sync_all().map_err(|e| e.to_string())?;
        }
        let observed = fs::symlink_metadata(&database).map_err(|e| e.to_string())?;
        if observed.len() > DATABASE_LIMIT {
            return Err("テスト所有DBが上限を超えています".into());
        }
        let proof = RootProof {
            schema_version: 1,
            path: root.clone(),
            directory,
            database: private(&win::open_metadata(&database)?, false)?,
            lock: win::Identity::file(&lock)?,
        };
        let db = Connection::open(&database).map_err(|e| e.to_string())?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;",
        )
        .map_err(|e| e.to_string())?;
        if fresh {
            db.execute_batch(&records::create_sql())
                .map_err(|e| e.to_string())?;
            records::insert_metadata(&db, &records::encode(&proof)?)?;
        }
        let (text, digest) = records::metadata(&db)?;
        if records::decode::<RootProof>(&text, &digest)? != proof {
            return Err("テスト所有DB・親・排他ファイルが変更されています".into());
        }
        // Reject modified schemas before accepting an executable SQLite trigger.
        if records::schema(&db)? != records::expected_schema()? {
            return Err("テスト所有DBのスキーマが変更されています".into());
        }
        Ok(Arc::new(Self {
            root,
            pin,
            proof,
            db: Mutex::new(db),
            _lock: lock,
        }))
    }
    fn verify(&self) -> Result<(), String> {
        if private(&self.pin, true)? != self.proof.directory
            || win::Identity::at(&self.root)? != self.proof.directory
            || win::Identity::at(&self.root.join("ownership.sqlite3"))? != self.proof.database
            || win::Identity::file(&self._lock)? != self.proof.lock
        {
            return Err("テスト所有台帳が変更されています".into());
        }
        Ok(())
    }
    pub(super) fn allocate(self: &Arc<Self>, request: Request) -> Result<Area, String> {
        records::validate_request(&request)?;
        self.verify()?;
        let db = self.db.lock().map_err(|_| "テスト台帳の排他失敗")?;
        records::require_admissible(&db, &request.run_id)?;
        let lease = open(&self.root.join(lease_name(&request.run_id)), true, true)?;
        let path = self.root.join(payload_name(&request.run_id));
        std::fs::create_dir(&path).map_err(|e| e.to_string())?;
        win::set_private(&path)?;
        let mut record = Pending {
            schema_version: 1,
            directory: win::Identity::at(&path)?,
            lease: win::Identity::file(&lease)?,
            request,
            proof_hash: String::new(),
        };
        records::insert(&db, &mut record)?;
        Ok(Area {
            registry: self.clone(),
            record,
            lease: Mutex::new(Some(lease)),
        })
    }
    pub(super) fn pending(&self) -> Result<Vec<Pending>, String> {
        self.verify()?;
        let db = self.db.lock().map_err(|_| "テスト台帳の排他失敗")?;
        records::pending(&db)
    }
    pub(super) fn restore(self: &Arc<Self>, record: Pending) -> Result<Area, String> {
        let area = Area {
            registry: self.clone(),
            record,
            lease: Mutex::new(None),
        };
        area.check_record()?;
        Ok(area)
    }
    pub(super) fn collect(self: &Arc<Self>, record: Pending) -> Result<(), String> {
        super::files::TestDirectory::recover_owned(self.restore(record)?)
    }
}
impl Area {
    pub(super) fn path(&self) -> PathBuf {
        self.registry
            .root
            .join(payload_name(&self.record.request.run_id))
    }
    fn lease_path(&self) -> PathBuf {
        self.registry
            .root
            .join(lease_name(&self.record.request.run_id))
    }
    fn check_record(&self) -> Result<(), String> {
        self.registry.verify()?;
        let db = self
            .registry
            .db
            .lock()
            .map_err(|_| "テスト台帳の排他失敗")?;
        records::require_allocated(&db, &self.record)
    }
    pub(super) fn pin_directory(&self) -> Result<File, String> {
        self.validate_directory()?;
        win::open_metadata(&self.path())
    }
    pub(super) fn validate_directory(&self) -> Result<(), String> {
        self.check_record()?;
        if win::Identity::at(&self.path())? != self.record.directory {
            return Err("テスト音声の実体が変更されています".into());
        }
        Ok(())
    }
    pub(super) fn release_parent_lease(&self) {
        self.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
    pub(super) fn inherit(&self, command: &mut Command) -> Result<i32, String> {
        self.validate_directory()?;
        let guard = self.lease.lock().map_err(|_| "テスト取得所有の排他失敗")?;
        let lease = guard.as_ref().ok_or("回復したテストを再録音できません")?;
        if win::Identity::file(lease)? != self.record.lease {
            return Err("テスト取得所有が変更されています".into());
        }
        command.stdin(Stdio::from(lease.try_clone().map_err(|e| e.to_string())?));
        Ok(0)
    }
    pub(super) fn quiet(&self) -> Result<Quiet, String> {
        self.check_record()?;
        self.release_parent_lease();
        let lease = open(&self.lease_path(), false, true)?;
        if win::Identity::file(&lease)? != self.record.lease {
            return Err("テスト取得の所有が変更されています".into());
        }
        Ok(Quiet {
            registry: self.registry.clone(),
            run: self.record.request.run_id.clone(),
            lease,
        })
    }
    pub(super) fn finish(&self, quiet: &Quiet) -> Result<(), String> {
        self.check_record()?;
        if !Arc::ptr_eq(&self.registry, &quiet.registry)
            || quiet.run != self.record.request.run_id
            || win::Identity::file(&quiet.lease)? != self.record.lease
        {
            return Err("回収対象の所有が一致しません".into());
        }
        match fs::symlink_metadata(self.path()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
            Ok(_) => return Err("テスト音声の回収が完了していません".into()),
        };
        let db = self
            .registry
            .db
            .lock()
            .map_err(|_| "テスト台帳の排他失敗")?;
        records::mark_removed(&db, &quiet.run)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_owned_five_second_helper_completes_with_inherited_lease() {
        owned_synthetic_case("mon-five-second-test");
    }
    #[test]
    fn windows_owned_pc_only_test_keeps_system_audio_without_a_microphone_file() {
        owned_synthetic_case("system-only");
    }
    fn owned_synthetic_case(scenario: &str) {
        let temp = tempfile::tempdir().unwrap();
        let app_data = temp.path().join("録音前テスト 日本語");
        std::fs::create_dir(&app_data).unwrap();
        let registry = Registry::open(&app_data).unwrap();
        let mut request = crate::capture_test::tests::request();
        request.microphone_uid = "synthetic-microphone".into();
        let directory =
            crate::capture_test::files::TestDirectory::new_owned(&registry, request.clone())
                .unwrap();
        let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probes/windows-capture/build/Release/mon-windows-capture.exe");
        let command = crate::capture_test::command_for(
            &helper,
            &directory.path,
            &request,
            scenario,
            std::process::id(),
        )
        .unwrap();
        let mut command = crate::capture_test::with_lease(command, &directory).unwrap();
        command.arg("--synthetic").stderr(Stdio::piped());
        let spawned = std::time::Instant::now();
        let child = command.spawn().unwrap();
        drop(command);
        let output = child.wait_with_output().unwrap();
        let elapsed = spawned.elapsed();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // 保存フレーム数が足りないときだけ、ヘルパーの保存結果の要点を失敗に添える（#409）。
        let report = || {
            crate::capture_test::files::helper_report(
                &directory,
                elapsed,
                &format!("{:?}", output.status),
                &String::from_utf8_lossy(&output.stderr),
            )
        };
        let audio = crate::capture_test::files::verify(&directory, &request, &|| false).unwrap();
        let system = &audio.system.as_ref().unwrap().info;
        assert_eq!(
            (system.frames, system.sample_rate, system.channels),
            (80_000, 16_000, 1),
            "system の保存フレーム数が不足しています{}",
            report()
        );
        if scenario == "system-only" {
            assert!(audio.microphone.is_none());
            assert!(!directory.path.join("microphone.wav").exists());
            assert_eq!(
                audio
                    .system
                    .as_ref()
                    .unwrap()
                    .playback(&directory, "system", &|| false)
                    .unwrap()
                    .total_frames(),
                80_000,
                "system の再生フレーム数が不足しています{}",
                report()
            );
        } else {
            let microphone = &audio.microphone.as_ref().unwrap().info;
            assert_eq!(
                (
                    microphone.frames,
                    microphone.sample_rate,
                    microphone.channels
                ),
                (80_000, 16_000, 1),
                "microphone の保存フレーム数が不足しています{}",
                report()
            );
        }
        directory.cleanup().unwrap();
    }
    #[test]
    fn windows_owned_test_reports_early_lease_failure_and_rejects_another_parent() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::open(temp.path()).unwrap();
        let request = crate::capture_test::tests::request();
        let directory =
            crate::capture_test::files::TestDirectory::new_owned(&registry, request.clone())
                .unwrap();
        let other = temp.path().join("another-parent");
        std::fs::create_dir(&other).unwrap();
        let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probes/windows-capture/build/Release/mon-windows-capture.exe");
        let command = crate::capture_test::command(&helper, &other, &request).unwrap();
        let mut command = crate::capture_test::with_lease(command, &directory).unwrap();
        command.arg("--synthetic");
        let child = crate::capture_test::Probe(Mutex::new(command.spawn().unwrap()));
        drop(command);
        let error = crate::capture_test::watch(
            &directory,
            &child,
            &request,
            &std::sync::atomic::AtomicBool::new(false),
            std::time::Duration::from_secs(5),
            || panic!("lease failure must precede recording"),
        )
        .unwrap_err();
        assert!(
            error.contains("永続所有ディレクトリが一致しません"),
            "{error}"
        );
        assert!(std::fs::read_dir(other).unwrap().next().is_none());
        directory.cleanup().unwrap();
    }
    #[test]
    fn windows_parity_test_lease_survives_parent_handles_and_recovers_after_helper_exit() {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::open(temp.path()).unwrap();
        let request = crate::capture_test::tests::request();
        let area = registry.allocate(request.clone()).unwrap();
        let path = area.path();
        let directory = crate::capture_test::files::TestDirectory::restore_owned(area).unwrap();
        let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probes/windows-capture/build/Release/mon-windows-capture.exe")
            .canonicalize()
            .unwrap();
        let mut launch = crate::capture_test::owned_command(&helper, &directory, &request).unwrap();
        // Exercise the inherited lease before the helper writes audio or
        // metadata. Killing a running helper can leave an atomic-write staging
        // file, which recovery correctly retains as an unknown payload.
        launch
            .arg("--synthetic")
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let mut child = launch.spawn().unwrap();
        drop(launch);
        drop(directory);
        drop(registry);
        let registry = Registry::open(temp.path()).unwrap();
        let record = registry.pending().unwrap().pop().unwrap();
        assert!(
            registry.collect(record.clone()).is_err(),
            "a live inherited lease must retain the audio"
        );
        assert!(path.exists());
        child.kill().unwrap();
        child.wait().unwrap();
        registry.collect(record).unwrap();
        assert!(!path.exists());
        assert!(registry.pending().unwrap().is_empty());
    }
    #[test]
    fn windows_parity_test_recovery_keeps_unknown_payload() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::open(temp.path()).unwrap();
        let area = registry
            .allocate(crate::capture_test::tests::request())
            .unwrap();
        let path = area.path();
        std::fs::write(path.join("unregistered"), b"external bytes").unwrap();
        drop(area);
        assert!(registry
            .collect(registry.pending().unwrap().pop().unwrap())
            .is_err());
        assert_eq!(
            std::fs::read(path.join("unregistered")).unwrap(),
            b"external bytes"
        );
    }
}
