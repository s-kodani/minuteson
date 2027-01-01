use super::*;

#[test]
fn legacy_restore_journals_roll_back_or_finish_based_on_published_bootstrap() {
    for stage in ["database", "published"] {
        let f = Fixture::new(false);
        std::fs::create_dir(f.root.join("voices")).unwrap();
        std::fs::write(f.root.join("voices/original"), b"original voice").unwrap();
        let original = std::fs::read(f.root.join(DB)).unwrap();
        let (b, s, id) = f.prepare();
        FAIL.with(|failure| *failure.borrow_mut() = Some(stage.into()));
        let interrupted = execute(b, &s, &id, None, &|_| {});
        FAIL.with(|failure| *failure.borrow_mut() = None);
        assert_eq!(interrupted.unwrap_err(), "reset test interruption");

        // The legacy reconstruction engine also wrote version-1 journals,
        // with identities for a restored meeting, voice and model directory.
        // Recreate those durable entries without the retired builder.
        let journal_path = f.config.join(JOURNAL);
        let (_, mut journal): (String, Journal) =
            serde_json::from_slice(&read_private(&journal_path, MAX_RECORD).unwrap()).unwrap();
        let published = stage == "published";
        for (name, app_data) in [("meetings", false), ("voices", false), ("models", true)] {
            let parent = if app_data {
                journal.model_parent()
            } else {
                &journal.meeting.path
            };
            let root = journal
                .roots
                .iter()
                .position(|root| root.path == parent)
                .unwrap();
            let reserved = journal.workspace(root).join(format!("new-{name}"));
            create_directory(&reserved).unwrap();
            std::fs::write(reserved.join("reconstructed"), name.as_bytes()).unwrap();
            let entry = Fresh {
                name: name.into(),
                identity: Identity::read(&directory(&reserved).unwrap()).unwrap(),
                app_data,
            };
            if published || !app_data {
                rename(&reserved, &journal.fresh_path(&entry), false).unwrap();
            }
            journal.fresh.push(entry);
        }
        journal.save().unwrap();
        recover(&f.config, &f.data).unwrap();
        assert!(!journal_path.exists());
        assert!(!f.root.join(PENDING).exists());

        if published {
            assert_eq!(
                std::fs::read(f.root.join("meetings/reconstructed")).unwrap(),
                b"meetings"
            );
            assert_eq!(
                std::fs::read(f.root.join("voices/reconstructed")).unwrap(),
                b"voices"
            );
            assert_eq!(
                std::fs::read(f.data.join("models/reconstructed")).unwrap(),
                b"models"
            );
            assert!(!f.root.join("meetings/old").exists());
            assert!(!f.root.join("voices/original").exists());
            assert!(!f.data.join("models/large").exists());
        } else {
            assert_eq!(std::fs::read(f.root.join(DB)).unwrap(), original);
            assert!(f.root.join("meetings/old/audio.flac").is_file());
            assert!(f.root.join("voices/original").is_file());
            assert!(f.data.join("models/large/model.bin").is_file());
            for fresh in journal
                .fresh
                .iter()
                .filter(|fresh| ["meetings", "voices", "models"].contains(&fresh.name.as_str()))
            {
                assert!(!journal.fresh_path(fresh).join("reconstructed").exists());
                let workspace = journal.fresh_workspace(fresh).unwrap();
                let retained = workspace
                    .parent()
                    .unwrap()
                    .with_file_name(format!("MON-reset-retained-{id}"));
                assert!(retained
                    .join(workspace.file_name().unwrap())
                    .join("reconstructed")
                    .is_file());
            }
        }
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    data: PathBuf,
    config: PathBuf,
    root: PathBuf,
}
impl Fixture {
    fn new(overlap: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let data = base.join("app-data");
        crate::native_fs::private_directories(&data, false).unwrap();
        let config = if overlap {
            data.clone()
        } else {
            base.join("config")
        };
        if !overlap {
            crate::native_fs::private_directories(&config, false).unwrap();
        }
        let root = if cfg!(windows) {
            data.clone()
        } else {
            data.join("data")
        };
        if root != data {
            crate::native_fs::private_directories(&root, false).unwrap();
        }
        write_new(
            &root.join(DB),
            b"unrecognized old database, intentionally not SQLite",
        )
        .unwrap();
        for p in [
            root.join("meetings/old"),
            root.join("inference-runtimes/old"),
            data.join("models/large"),
            data.join("model-downloads/partial"),
        ] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(root.join("meetings/old/audio.flac"), b"old audio").unwrap();
        std::fs::write(
            root.join("inference-runtimes/old/worker"),
            b"RUNTIME MUST NOT BE COPIED",
        )
        .unwrap();
        std::fs::write(
            data.join("models/large/model.bin"),
            b"MODEL BODY MUST NOT BE COPIED",
        )
        .unwrap();
        std::fs::write(
            data.join("model-downloads/partial/payload"),
            b"PARTIAL MODEL MUST NOT BE COPIED",
        )
        .unwrap();
        std::fs::write(root.join("existing.monbackup"), b"external backup").unwrap();
        std::fs::create_dir_all(data.join("logs")).unwrap();
        std::fs::write(data.join("logs/running.log"), b"active log").unwrap();
        Self {
            _temp: temp,
            data,
            config,
            root,
        }
    }
    fn prepare(&self) -> (Bootstrap, Selection, String) {
        let b = open(&self.config, &self.data).unwrap();
        let s = inspect(&b, &self.data).unwrap();
        assert_eq!(s.root(), self.root);
        (b, s, Uuid::new_v4().to_string())
    }
    fn fresh(&self) {
        let (storage, b) = crate::bootstrap::admit_storage(&self.config, &self.data)
            .map_err(|e| format!("{e:?}"))
            .unwrap();
        assert_eq!(storage.root(), self.root);
        assert!(storage.list_meetings().unwrap().is_empty());
        assert!(!self.data.join("models/large/model.bin").exists());
        assert!(!self.data.join("model-downloads").exists());
        assert!(!self.root.join("inference-runtimes").exists());
        assert!(self.root.join("existing.monbackup").is_file());
        assert_eq!(
            std::fs::read(self.data.join("logs/running.log")).unwrap(),
            b"active log"
        );
        assert!(!self.config.join(JOURNAL).exists());
        drop(storage);
        drop(b);
    }
    fn old(&self) {
        assert_eq!(
            std::fs::read(self.root.join(DB)).unwrap(),
            b"unrecognized old database, intentionally not SQLite"
        );
        assert!(self.root.join("meetings/old/audio.flac").is_file());
        assert!(self.data.join("models/large/model.bin").is_file());
        assert!(self.root.join("inference-runtimes/old/worker").is_file());
        assert!(!self.config.join(JOURNAL).exists());
    }
}
#[test]
fn explicit_reset_with_and_without_archive_excludes_model_payloads_even_with_overlapping_roots() {
    for overlap in [false, true] {
        for archive in [false, true] {
            let f = Fixture::new(overlap);
            assert!(crate::bootstrap::admit_storage(&f.config, &f.data).is_err());
            let (b, s, id) = f.prepare();
            let parent = f._temp.path().canonicalize().unwrap();
            let to = destination(&s, &parent, &id).unwrap();
            execute(b, &s, &id, archive.then_some(to.as_path()), &|_| {}).unwrap();
            f.fresh();
            if archive {
                let mut found_audio = false;
                for item in std::fs::read_dir(&to).unwrap() {
                    let p = item.unwrap().path();
                    let n = p.file_name().unwrap().to_str().unwrap();
                    assert!(!n.contains("models") && !n.contains("model-downloads"));
                    assert!(!n.contains("inference-runtimes"));
                    if p.join("old/audio.flac").is_file() {
                        found_audio = true;
                    }
                    if p.is_file() {
                        let bytes = std::fs::read(p).unwrap();
                        assert!(!bytes.windows(10).any(|b| b == b"MODEL BODY"));
                    }
                }
                assert!(found_audio);
                assert!(!to.extension().is_some_and(|x| x == "monbackup"));
            } else {
                assert!(!to.exists());
            }
        }
    }
}
#[test]
fn interruption_recovers_before_normal_admission_at_every_transaction_stage() {
    for stage in [
        "prepared",
        "move",
        "staged",
        "fresh_reserved",
        "fresh_installed",
        "database",
        "published",
        "committed",
        "cleanup",
    ] {
        let f = Fixture::new(false);
        let (b, s, id) = f.prepare();
        FAIL.with(|p| *p.borrow_mut() = Some(stage.into()));
        let e = execute(b, &s, &id, None, &|_| {}).unwrap_err();
        assert_eq!(e, "reset test interruption", "{stage}");
        FAIL.with(|p| *p.borrow_mut() = None);
        assert!(f.config.join(JOURNAL).is_file());
        assert!(Storage::open_with_models(f.root.clone(), f.data.join("models")).is_err());
        recover(&f.config, &f.data).unwrap_or_else(|e| panic!("{stage}: {e}"));
        if ["published", "committed", "cleanup"].contains(&stage) {
            f.fresh();
        } else {
            f.old();
        }
        recover(&f.config, &f.data).unwrap();
    }
}

#[cfg(target_os = "macos")]
fn interrupted_reset(f: &Fixture, stage: &str) -> Journal {
    let (b, selection, id) = f.prepare();
    FAIL.with(|failure| *failure.borrow_mut() = Some(stage.into()));
    let result = execute(b, &selection, &id, None, &|_| {});
    FAIL.with(|failure| *failure.borrow_mut() = None);
    assert_eq!(result.unwrap_err(), "reset test interruption");
    serde_json::from_slice::<(String, Journal)>(&std::fs::read(f.config.join(JOURNAL)).unwrap())
        .unwrap()
        .1
}

#[cfg(target_os = "macos")]
fn write_test_journal(journal: &Journal) -> Vec<u8> {
    let digest = hash(&serde_json::to_vec(journal).unwrap());
    let bytes = serde_json::to_vec(&(digest, journal)).unwrap();
    std::fs::write(journal.path(), &bytes).unwrap();
    bytes
}

#[cfg(target_os = "macos")]
#[test]
fn reset_resumes_with_new_device_numbers_before_and_after_publication() {
    for stage in ["move", "fresh_reserved", "database", "published"] {
        let f = Fixture::new(false);
        let mut journal = interrupted_reset(&f, stage);
        for location in [&mut journal.config, &mut journal.data, &mut journal.meeting]
            .into_iter()
            .chain(journal.roots.iter_mut())
        {
            location.identity.device ^= 1;
        }
        journal.lock_identity.device ^= 1;
        for workspace in &mut journal.workspaces {
            workspace.identity.device ^= 1;
        }
        for entry in &mut journal.entries {
            entry.identity.device ^= 1;
        }
        for fresh in &mut journal.fresh {
            fresh.identity.device ^= 1;
        }
        if stage == "published" {
            let selection_path = f.config.join(NAME);
            let mut document: Document =
                serde_json::from_slice(&std::fs::read(&selection_path).unwrap()).unwrap();
            document.record.current.directory.device ^= 1;
            document.record.current.database.device ^= 1;
            document.sha256 = hash(&serde_json::to_vec(&document.record).unwrap());
            let selection = serde_json::to_vec(&document).unwrap();
            std::fs::write(&selection_path, &selection).unwrap();
            journal.new_bootstrap = Some(hash(&selection));
            let bytes = write_test_journal(&journal);
            FAIL.with(|failure| *failure.borrow_mut() = Some("cleanup".into()));
            let result = recover(&f.config, &f.data);
            FAIL.with(|failure| *failure.borrow_mut() = None);
            assert_eq!(result.unwrap_err(), "reset test interruption");
            assert_eq!(std::fs::read(journal.path()).unwrap(), bytes);
            recover(&f.config, &f.data).unwrap();
            assert_eq!(std::fs::read(selection_path).unwrap(), selection);
            f.fresh();
        } else {
            write_test_journal(&journal);
            recover(&f.config, &f.data).unwrap_or_else(|error| panic!("{stage}: {error}"));
            f.old();
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn reset_rejects_different_persistent_objects_and_post_admission_device_changes() {
    let f = Fixture::new(false);
    let mut journal = interrupted_reset(&f, "staged");
    let path = journal.target(0, &journal.entries[0]);
    journal.entries[0].identity.inode ^= 1;
    let invalid = write_test_journal(&journal);
    assert!(recover(&f.config, &f.data)
        .unwrap_err()
        .contains("退避作業領域が変更"));
    assert_eq!(std::fs::read(journal.path()).unwrap(), invalid);
    journal.entries[0].identity.inode ^= 1;
    write_test_journal(&journal);

    let lease = RootLease::acquire(&f.root, true).unwrap();
    let mut rollback = RollbackFiles::admit(&journal, true).unwrap();
    // 受付後、最初の逆 rename の直前にデバイス番号だけが異なる状態を再現する。
    let last = rollback.staged.iter().rposition(Option::is_some).unwrap();
    rollback.staged[last].as_mut().unwrap().device ^= 1;
    assert!(rollback
        .rollback(&journal, &lease)
        .unwrap_err()
        .contains("退避作業領域が変更"));
    assert!(journal.target(last, &journal.entries[last]).exists());
    assert!(path.exists());
    assert!(journal.path().exists());
    drop(lease);
    recover(&f.config, &f.data).unwrap();
    f.old();
}
#[test]
fn archive_error_and_bad_destinations_leave_the_old_data_untouched() {
    let f = Fixture::new(true);
    let (b, s, id) = f.prepare();
    for bad in [&f.root, &f.data.join("models"), &f.config] {
        assert!(destination(&s, bad, &id).is_err());
    }
    let to = destination(&s, &f._temp.path().canonicalize().unwrap(), &id).unwrap();
    std::fs::create_dir(&to).unwrap();
    assert!(execute(b, &s, &id, Some(&to), &|_| {}).is_err());
    f.old();
}
#[test]
fn changed_source_and_competing_storage_are_rejected() {
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    let lease = RootLease::acquire(&f.root, true).unwrap();
    assert!(RootLease::acquire(&f.root, true).is_err());
    assert!(execute(b, &s, &id, None, &|_| {}).is_err());
    drop(lease);
    f.old();
    let (b, s, id) = f.prepare();
    let old = f.root.join("preserved-db");
    std::fs::rename(f.root.join(DB), &old).unwrap();
    std::fs::write(f.root.join(DB), b"replacement database").unwrap();
    assert!(execute(b, &s, &id, None, &|_| {}).is_err());
    assert_eq!(
        std::fs::read(f.root.join(DB)).unwrap(),
        b"replacement database"
    );
    assert!(old.is_file());
}
#[cfg(unix)]
#[test]
fn symlinked_archive_data_is_rejected_but_model_contents_are_never_read() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    symlink(
        f.data.join("models/large/model.bin"),
        f.root.join("meetings/link"),
    )
    .unwrap();
    let to = destination(&s, &f._temp.path().canonicalize().unwrap(), &id).unwrap();
    assert!(execute(b, &s, &id, Some(&to), &|_| {}).is_err());
    f.old();
    std::fs::remove_file(f.root.join("meetings/link")).unwrap();
    let (b, s, id) = f.prepare();
    std::fs::set_permissions(
        f.data.join("models/large/model.bin"),
        std::fs::Permissions::from_mode(0o0),
    )
    .unwrap();
    let to = destination(&s, &f._temp.path().canonicalize().unwrap(), &id).unwrap();
    execute(b, &s, &id, Some(&to), &|_| {}).unwrap();
    f.fresh();
}
#[test]
fn recovery_never_deletes_a_replacement_database() {
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    FAIL.with(|p| *p.borrow_mut() = Some("committed".into()));
    assert!(execute(b, &s, &id, None, &|_| {}).is_err());
    FAIL.with(|p| *p.borrow_mut() = None);
    std::fs::rename(f.root.join(DB), f.root.join("new-db-kept")).unwrap();
    std::fs::write(f.root.join(DB), b"new data after interrupted reset").unwrap();
    assert!(recover(&f.config, &f.data).is_err());
    assert_eq!(
        std::fs::read(f.root.join(DB)).unwrap(),
        b"new data after interrupted reset"
    );
    assert!(f.root.join("new-db-kept").is_file());
}
#[test]
fn registered_rejected_schema_resets_settings_and_keeps_the_selected_root() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let data = base.join("data");
    let config = base.join("config");
    crate::native_fs::private_directories(&data, false).unwrap();
    let b = Bootstrap::open(&config, &data).unwrap();
    let storage = b.open_storage().unwrap();
    let root = storage.root().to_owned();
    storage.create_meeting("消える会議").unwrap();
    storage
        .save_ui_preferences(
            0,
            serde_json::from_value(
                serde_json::json!({"schemaVersion":1,"theme":"dark","colorTheme":"purple"}),
            )
            .unwrap(),
        )
        .unwrap();
    mon_storage::test_support::database::seed_unavailable_old_model(&storage);
    drop(storage);
    drop(b);
    let db = rusqlite::Connection::open(root.join(DB)).unwrap();
    db.execute_batch("UPDATE schema_migrations SET version=38,checksum='prerelease'")
        .unwrap();
    drop(db);
    assert!(crate::bootstrap::admit_storage(&config, &data).is_err());
    let b = open(&config, &data).unwrap();
    let s = inspect(&b, &data).unwrap();
    let id = Uuid::new_v4().to_string();
    let to = destination(&s, &base, &id).unwrap();
    execute(b, &s, &id, Some(&to), &|_| {}).unwrap();
    let (fresh, b) = crate::bootstrap::admit_storage(&config, &data)
        .map_err(|e| format!("{e:?}"))
        .unwrap();
    assert_eq!(fresh.root(), root);
    assert!(fresh.list_meetings().unwrap().is_empty());
    assert_eq!(
        fresh.ui_preferences().unwrap().payload,
        crate::storage::UiPreferences::default()
    );
    assert!(to.join("bootstrap.json").is_file());
    let old_image = std::fs::read_dir(&to)
        .unwrap()
        .map(|d| d.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with("-meetings.sqlite3")
        })
        .unwrap();
    let old = rusqlite::Connection::open_with_flags(
        old_image,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        old.query_row("SELECT count(*) FROM model_packages", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(fresh);
    drop(b);
}
/// A registered root with one meeting and the SQLite companion files that a crash
/// can leave behind, as a reset finds them.
struct Registered {
    _temp: tempfile::TempDir,
    config: PathBuf,
    data: PathBuf,
    root: PathBuf,
}
impl Registered {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let data = base.join("data");
        let config = base.join("config");
        crate::native_fs::private_directories(&data, false).unwrap();
        let b = Bootstrap::open(&config, &data).unwrap();
        let storage = b.open_storage().unwrap();
        let root = storage.root().to_owned();
        storage.create_meeting("残る会議").unwrap();
        drop(storage);
        drop(b);
        for name in ["meetings.sqlite3-wal", "meetings.sqlite3-shm"] {
            if !exists(&root.join(name)).unwrap() {
                write_new(&root.join(name), b"").unwrap();
            }
        }
        Self {
            _temp: temp,
            config,
            data,
            root,
        }
    }
    fn database(&self) -> Identity {
        Identity::read(&meta(&self.root.join(DB)).unwrap()).unwrap()
    }
    fn reset(&self, failure: &str) {
        let b = open(&self.config, &self.data).unwrap();
        let s = inspect(&b, &self.data).unwrap();
        FAIL.with(|p| *p.borrow_mut() = Some(failure.into()));
        let result = execute(b, &s, &Uuid::new_v4().to_string(), None, &|_| {});
        FAIL.with(|p| *p.borrow_mut() = None);
        assert!(result.is_err());
    }
    /// The next launch accepts the same database with its meeting.
    fn launches(&self, original: &Identity) {
        let (storage, b) = crate::bootstrap::admit_storage(&self.config, &self.data)
            .map_err(|e| format!("{e:?}"))
            .unwrap();
        assert_eq!(storage.root(), self.root);
        assert_eq!(storage.list_meetings().unwrap().len(), 1);
        assert_eq!(self.database(), *original);
        assert!(!self.config.join(JOURNAL).exists());
        drop(storage);
        drop(b);
    }
}
/// NTFS carries a file's creation time over to the next file of its name only for about
/// 15 seconds. Leaves every new file with its own time, as after a longer pause.
fn keep_new_files_creation_time(config: &Path) {
    #[cfg(windows)]
    {
        let config = config.to_owned();
        OBSERVE.with(|observe| {
            *observe.borrow_mut() = Some(Box::new(move |stage| {
                if stage == "fresh_installed" {
                    set_reserved_creation_time(&config);
                }
            }))
        });
    }
    #[cfg(not(windows))]
    let _ = config;
}
#[cfg(windows)]
fn set_reserved_creation_time(config: &Path) {
    let (_, j): (String, Journal) =
        serde_json::from_slice(&read_private(&config.join(JOURNAL), MAX_RECORD).unwrap()).unwrap();
    for fresh in &j.fresh {
        let path = j.fresh_path(fresh);
        if exists(&path).unwrap() {
            set_creation_time(&path, fresh.identity.birth_ns);
        }
    }
}
#[cfg(windows)]
fn set_creation_time(path: &Path, birth_ns: u64) {
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    let created = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(birth_ns);
    std::fs::OpenOptions::new()
        .access_mode(0x100)
        .share_mode(7)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_created(created))
        .unwrap();
}

#[test]
fn rolled_back_reset_keeps_the_database_for_the_next_launch() {
    // "publication_failure" rolls back in the running app, "database" at the next launch.
    for failure in ["publication_failure", "database"] {
        let f = Registered::new();
        let original = f.database();
        keep_new_files_creation_time(&f.config);
        f.reset(failure);
        f.launches(&original);
        OBSERVE.with(|observe| *observe.borrow_mut() = None);
    }
}

#[test]
fn rolled_back_reset_of_a_damaged_database_still_offers_salvage() {
    use std::io::Write;
    let f = Registered::new();
    std::fs::OpenOptions::new()
        .write(true)
        .open(f.root.join(DB))
        .unwrap()
        .write_all(&[b'x'; 200])
        .unwrap();
    let launch = || match crate::bootstrap::admit_storage(&f.config, &f.data) {
        Ok(_) => panic!("a damaged database was admitted"),
        Err(failure) => format!("{failure:?}"),
    };
    let before = launch();
    assert!(before.contains("salvage_available: true"), "{before}");
    keep_new_files_creation_time(&f.config);
    f.reset("database");
    OBSERVE.with(|observe| *observe.borrow_mut() = None);
    assert_eq!(launch(), before);
}

#[test]
fn reset_right_after_sqlite_removed_its_files_can_still_roll_back() {
    for failure in ["publication_failure", "database"] {
        let f = Registered::new();
        let original = f.database();
        // NTFS hands the creation time of a file just removed to the new one of its name.
        for name in ["meetings.sqlite3-wal", "meetings.sqlite3-shm"] {
            std::fs::remove_file(f.root.join(name)).unwrap();
        }
        f.reset(failure);
        f.launches(&original);
    }
}

/// What 1.1.x left when its rollback stopped: the new files removed and the last
/// `restored` originals moved back, with whatever creation time NTFS gave them.
fn stopped_rollback_of_1_1(f: &Registered, restored: usize) -> Journal {
    keep_new_files_creation_time(&f.config);
    f.reset("database");
    OBSERVE.with(|observe| *observe.borrow_mut() = None);
    let (_, j): (String, Journal) =
        serde_json::from_slice(&read_private(&f.config.join(JOURNAL), MAX_RECORD).unwrap())
            .unwrap();
    for fresh in &j.fresh {
        let path = j.fresh_path(fresh);
        if exists(&path).unwrap() {
            let metadata = meta(&path).unwrap();
            assert!(j.matches_installed(fresh, &metadata, false));
            remove_owned(&path, &Identity::read(&metadata).unwrap()).unwrap();
        }
    }
    for (i, entry) in j.entries.iter().enumerate().rev().take(restored) {
        rename(&j.target(i, entry), &j.source(entry), false).unwrap();
    }
    j
}

#[test]
fn rollback_that_an_earlier_version_stopped_resumes_and_restores_the_creation_time() {
    let mut restored = 1;
    loop {
        let f = Registered::new();
        let original = f.database();
        let j = stopped_rollback_of_1_1(&f, restored);
        recover(&f.config, &f.data).unwrap();
        for entry in &j.entries {
            let now = Identity::read(&meta(&j.source(entry)).unwrap()).unwrap();
            assert_eq!(now, entry.identity, "{restored}: {}", entry.name);
        }
        f.launches(&original);
        if restored >= j.entries.len() {
            break;
        }
        restored += 1;
    }
}

#[test]
fn stopped_rollback_does_not_adopt_another_file_or_an_unrecorded_creation_time() {
    let changes: &[&str] = if cfg!(windows) {
        &["another_file", "unrecorded_time"]
    } else {
        &["another_file"]
    };
    for change in changes {
        let f = Registered::new();
        let j = stopped_rollback_of_1_1(&f, usize::MAX);
        let database = f.root.join(DB);
        let reserved = j.fresh.iter().find(|fresh| fresh.name == DB).unwrap();
        let reserved = reserved.identity.birth_ns;
        let set_time = |birth_ns: u64| {
            #[cfg(windows)]
            set_creation_time(&database, birth_ns);
            #[cfg(not(windows))]
            let _ = birth_ns;
        };
        if *change == "another_file" {
            let content = std::fs::read(&database).unwrap();
            std::fs::rename(&database, f.root.join("kept-database")).unwrap();
            write_new(&database, &content).unwrap();
            set_time(reserved);
        } else {
            set_time(reserved - 100);
        }
        assert_eq!(
            recover(&f.config, &f.data).unwrap_err(),
            "元データの所在を確認できません",
            "{change}"
        );
        assert!(f.config.join(JOURNAL).is_file(), "{change}");
    }
}

#[test]
fn archive_parent_and_workspace_replacements_are_never_adopted() {
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    let parent = f._temp.path().canonicalize().unwrap().join("archive");
    std::fs::create_dir(&parent).unwrap();
    let archive = Archive::select(&s, &parent, &id).unwrap();
    std::fs::rename(&parent, parent.with_file_name("kept-archive")).unwrap();
    std::fs::create_dir(&parent).unwrap();
    assert!(archive.verify().is_err());
    drop(b);
    f.old();
    let (b, s, id) = f.prepare();
    FAIL.with(|p| *p.borrow_mut() = Some("staged".into()));
    assert!(execute(b, &s, &id, None, &|_| {}).is_err());
    FAIL.with(|p| *p.borrow_mut() = None);
    let (_, j): (String, Journal) =
        serde_json::from_slice(&read_private(&f.config.join(JOURNAL), MAX_RECORD).unwrap())
            .unwrap();
    let workspace = j.workspace(j.workspaces[0].root);
    let kept = workspace.with_file_name("preserved-workspace");
    std::fs::rename(&workspace, &kept).unwrap();
    std::fs::create_dir(&workspace).unwrap();
    assert!(recover(&f.config, &f.data).is_err());
    assert!(kept.is_dir());
}
#[test]
fn rollback_itself_can_be_interrupted_without_deleting_restored_data() {
    for stage in ["removed", "renamed", "restored"] {
        let f = Fixture::new(false);
        let original = Identity::read(&meta(&f.root.join(DB)).unwrap()).unwrap();
        let (b, s, id) = f.prepare();
        keep_new_files_creation_time(&f.config);
        FAIL.with(|p| *p.borrow_mut() = Some("database".into()));
        assert!(execute(b, &s, &id, None, &|_| {}).is_err());
        // Interrupt the rollback at the stage; each restart resumes it. Every restart
        // passes "removed", so only one of them is interrupted there.
        FAIL.with(|p| *p.borrow_mut() = Some(stage.into()));
        let mut interruptions = 0;
        while let Err(error) = recover(&f.config, &f.data) {
            assert_eq!(error, "reset test interruption", "{stage}");
            interruptions += 1;
            assert!(interruptions < 20, "{stage}");
            if stage == "removed" {
                FAIL.with(|p| *p.borrow_mut() = None);
            }
        }
        FAIL.with(|p| *p.borrow_mut() = None);
        OBSERVE.with(|observe| *observe.borrow_mut() = None);
        assert!(interruptions > 0, "{stage}");
        f.old();
        assert_eq!(
            Identity::read(&meta(&f.root.join(DB)).unwrap()).unwrap(),
            original,
            "{stage}"
        );
    }
}

#[test]
fn disk_full_and_interrupted_copy_do_not_change_any_source_data() {
    for fault in ["disk_full", "copy_failure"] {
        let f = Fixture::new(false);
        let (b, s, id) = f.prepare();
        let to = destination(&s, &f._temp.path().canonicalize().unwrap(), &id).unwrap();
        FAIL.with(|p| *p.borrow_mut() = Some(fault.into()));
        assert!(execute(b, &s, &id, Some(&to), &|_| {}).is_err());
        FAIL.with(|p| *p.borrow_mut() = None);
        f.old();
        assert!(to.join("MON-reset-incomplete.json").is_file());
        assert!(!to.join("MON-reset-info.json").exists());
    }
}
#[cfg(windows)]
#[test]
fn windows_locked_file_rolls_back_precommit_renames() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(f.root.join(DB))
        .unwrap();
    assert!(execute(b, &s, &id, None, &|_| {}).is_err());
    drop(locked);
    f.old();
}

#[test]
fn reset_refuses_a_live_capture_lease_without_reading_its_ownership_database() {
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    let area = f.data.join(if cfg!(windows) {
        ".mon-capture-tests-windows-v1"
    } else {
        ".mon-capture-tests"
    });
    create_directory(&area).unwrap();
    let lease = area.join(format!("lease-{}", Uuid::new_v4()));
    write_new(&lease, b"").unwrap();
    let owner = open_file(&lease, libc::O_RDWR).unwrap();
    owner.try_lock().unwrap();
    assert!(execute(b, &s, &id, None, &|_| {}).is_err());
    drop(owner);
    f.old();
    let (b, s, id) = f.prepare();
    execute(b, &s, &id, None, &|_| {}).unwrap();
    f.fresh();
    assert!(!area.exists());
}

#[test]
fn interrupted_archive_has_a_durable_receipt_and_recovers_without_changing_sources() {
    let f = Fixture::new(false);
    let (b, s, id) = f.prepare();
    let to = destination(&s, &f._temp.path().canonicalize().unwrap(), &id).unwrap();
    FAIL.with(|p| *p.borrow_mut() = Some("archiving".into()));
    assert!(execute(b, &s, &id, Some(&to), &|_| {}).is_err());
    FAIL.with(|p| *p.borrow_mut() = None);
    let (_, j): (String, Journal) =
        serde_json::from_slice(&read_private(&f.config.join(JOURNAL), MAX_RECORD).unwrap())
            .unwrap();
    assert!(j.phase == Phase::Archiving);
    assert!(j.workspaces.is_empty());
    recover(&f.config, &f.data).unwrap();
    f.old();
}

#[cfg(unix)]
#[test]
#[ignore = "child process for the duplicate-open lock regression"]
fn sqlite_lock_child() {
    let root = std::env::var_os("MON_RESET_SQLITE_LOCK_ROOT").expect("synthetic child root");
    let db = rusqlite::Connection::open(PathBuf::from(root).join(DB)).unwrap();
    db.busy_timeout(std::time::Duration::ZERO).unwrap();
    let error = db
        .query_row("SELECT count(*) FROM meetings", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect_err("the original SQLite connection must remain exclusive");
    assert!(
        matches!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        ),
        "{error}"
    );
}
#[cfg(unix)]
#[test]
fn duplicate_storage_open_preserves_the_original_sqlite_process_locks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let storage = Storage::open(root.clone()).unwrap();
    storage.create_meeting("retained exclusive owner").unwrap();
    assert!(Storage::open(root.clone()).is_err());
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bootstrap::reset::tests::sqlite_lock_child",
            "--ignored",
            "--test-threads=1",
        ])
        .env("MON_RESET_SQLITE_LOCK_ROOT", &root)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(storage.list_meetings().unwrap().len(), 1);
}

#[test]
fn startup_reset_removes_registered_voice_files_and_includes_them_in_raw_archives() {
    for archive in [false, true] {
        let f = Fixture::new(false);
        let person = Uuid::new_v4().to_string();
        let sample = Uuid::new_v4().to_string();
        let relative = format!("voices/{person}/{sample}.wav");
        let clip = f.root.join(&relative);
        std::fs::create_dir_all(clip.parent().unwrap()).unwrap();
        std::fs::write(&clip, b"REGISTERED VOICE").unwrap();
        let (b, s, id) = f.prepare();
        let parent = f._temp.path().canonicalize().unwrap();
        let to = destination(&s, &parent, &id).unwrap();
        execute(b, &s, &id, archive.then_some(to.as_path()), &|_| {}).unwrap();
        f.fresh();
        assert!(!f.root.join("voices").exists());
        if archive {
            let found = std::fs::read_dir(&to).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .path()
                    .join(format!("{person}/{sample}.wav"))
                    .is_file()
            });
            assert!(found, "raw reset archive omitted the voice tree");
        }
    }
}
