//! The owned and really moved startup fixture, shared by the startup tests here
//! and the application's restored-audio reconfirmation tests. All data is
//! synthetic; admission, storage, placement and cold bootstrap are real.
use crate::storage::deletion::{audio, operations};
use crate::{bootstrap::fixture::CONFIG_NAME as NAME, bootstrap::Bootstrap, storage::Storage};
use mon_admission::Admission;
use rusqlite::{Connection, OpenFlags};
use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

/// Registers the real admission gate and the real owned copy that storage
/// fixtures need.
pub fn install() {
    mon_admission::test_support::install();
    crate::storage::deletion::relocation::receiver::install_synthetic_copy_inspector(
        inspect_synthetic_copy,
    );
}

/// A saved meeting whose audio was deleted under a real maintenance lease.
pub fn deleted_current_meeting_for_test(storage: &Storage, operation: &str) -> String {
    let meeting = crate::test_support::backup_fixture_meeting(storage, operation);
    let lease = Admission::default()
        .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
        .unwrap();
    crate::test_support::delete_meeting_audio_with_admission(storage, &meeting, &lease).unwrap();
    meeting
}

pub struct NativeFixture {
    pub bootstrap: Option<Bootstrap>,
    pub storage: Option<Storage>,
    pub config: PathBuf,
    pub legacy: PathBuf,
    pub target: PathBuf,
    pub operation: String,
    pub meeting: String,
    pub deletion: String,
    pub audio: String,
    pub full_deletion: Option<String>,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    pub _base: tempfile::TempDir,
}

impl NativeFixture {
    pub fn new(kept: bool, full: bool) -> Self {
        Self::with_audio_path(kept, full, false)
    }
    pub fn with_audio_path(kept: bool, full: bool, long: bool) -> Self {
        install();
        let base = tempfile::tempdir().unwrap();
        let parent = base.path().canonicalize().unwrap();
        let config = parent.join("config");
        let legacy = parent.join("app-data");
        let bootstrap = Bootstrap::open(&config, &legacy).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        let meeting = storage
            .create_meeting("SYNTHETIC NATIVE HISTORY")
            .unwrap()
            .id;
        let audio = if long {
            let prefix = format!("meetings/{meeting}/audio/");
            let leaf = "/source-long.flac";
            let remaining = 256 - prefix.len() - leaf.len();
            let padding = format!(
                "{}{}",
                "あ".repeat(remaining / 3),
                "a".repeat(remaining % 3)
            );
            let relative = format!("{prefix}{padding}{leaf}");
            assert_eq!(relative.len(), 256);
            relative
        } else {
            format!("meetings/{meeting}/audio/source.flac")
        };
        let file = storage.root().join(&audio);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"SYNTHETIC AUDIO").unwrap();
        std::fs::write(
            file.parent().unwrap().join("retained.txt"),
            b"SYNTHETIC TEXT",
        )
        .unwrap();
        storage
            .register_ready_meeting_asset(&meeting, Path::new(&audio), "audio/flac")
            .unwrap();
        let lease = Admission::default()
            .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
            .unwrap();
        let deletion = Uuid::new_v4().to_string();
        audio::intent::prepare(
            &storage,
            &deletion,
            &audio::Census::capture(&storage, &meeting, &crate::test_support::never_cancelled)
                .unwrap(),
            audio::intent::Policy {
                include_unregistered_audio: true,
                retain_unclassified: true,
            },
            &lease,
            &crate::test_support::never_cancelled,
        )
        .unwrap();
        if kept {
            audio::intent::keep_unstarted(
                &storage,
                &deletion,
                &lease,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
        } else {
            audio::intent::removal::start(
                &storage,
                &deletion,
                &lease,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
            audio::intent::removal::run(
                &storage,
                &deletion,
                &lease,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
            audio::intent::removal::completion::finish(
                &storage,
                &deletion,
                &lease,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
        }
        drop(lease);
        let mut full_deletion = None;
        if full {
            let mut p = operations::Prepared::fresh(
                &storage,
                &meeting,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
            let view = p.preview();
            full_deletion = Some(view.operation_id.clone());
            let lease = Admission::default()
                .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
                .unwrap();
            assert!(
                p.execute(
                    &storage,
                    &lease,
                    &view.confirmation_id,
                    true,
                    &crate::test_support::never_cancelled,
                    &|_| {}
                )
                .unwrap()
                .deleted
            );
        }
        let target = parent.join("target");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&target)
            .unwrap();
        Self {
            _base: base,
            bootstrap: Some(bootstrap),
            storage: Some(storage),
            config,
            legacy,
            target,
            operation: Uuid::new_v4().to_string(),
            meeting,
            deletion,
            audio,
            full_deletion,
        }
    }
    pub fn select(&mut self) {
        let storage = self.storage.as_ref().unwrap();
        let bootstrap = self.bootstrap.as_ref().unwrap();
        let snapshot = storage
            .prepare_relocation_snapshot(&crate::test_support::never_cancelled)
            .unwrap();
        bootstrap
            .begin_move(
                &self.operation,
                &Uuid::new_v4().to_string(),
                &self.target,
                snapshot.manifest_hash(),
                0,
            )
            .unwrap();
        let mut p = bootstrap
            .pending_placement_for_test(&self.operation, &snapshot)
            .unwrap();
        p.copy(&snapshot, &crate::test_support::never_cancelled)
            .unwrap();
        let h = snapshot
            .prepare_control_handoff(&crate::test_support::never_cancelled)
            .unwrap();
        p.install_history(&h, &crate::test_support::never_cancelled)
            .unwrap();
        p.inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
            .unwrap()
            .require_clean()
            .unwrap();
        let confirmation = p.confirmation_id_for_test().to_owned();
        let revision = bootstrap.view().unwrap().revision;
        let selected = p
            .activate_for_restart(
                &h,
                &confirmation,
                revision,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
        assert_eq!(selected.meeting_root, self.target);
        assert!(selected.restart_required && storage.restart_required());
        let config = std::fs::read(self.config.join(NAME)).unwrap();
        assert_eq!(
            p.activate_for_restart(
                &h,
                &confirmation,
                revision,
                &crate::test_support::never_cancelled
            )
            .unwrap()
            .meeting_root,
            self.target
        );
        assert_eq!(std::fs::read(self.config.join(NAME)).unwrap(), config);
        drop(p);
        drop(h);
        drop(snapshot);
        drop(self.storage.take());
        drop(self.bootstrap.take());
    }
    pub fn open(&self) -> (Bootstrap, Storage) {
        let b = Bootstrap::open(&self.config, &self.legacy).unwrap();
        let storage = b.open_storage().unwrap();
        (b, storage)
    }
    pub fn record(&self) -> String {
        let db = Connection::open_with_flags(
            self.target.join("meetings.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        self.read_record(&db)
    }
    pub fn live_record(&self, storage: &Storage) -> String {
        crate::storage::deletion::relocation::receiver::synthetic_consent_record(
            storage,
            &self.deletion,
        )
    }
    pub fn read_record(&self, db: &Connection) -> String {
        db.query_row("SELECT json_array(target_manifest_json,target_hash,consent_at,created_at) FROM maintenance_operations WHERE id=?1",[&self.deletion],|r|r.get(0)).unwrap()
    }
}

pub fn select_current(b: &Bootstrap, storage: &Storage, target: &Path) -> serde_json::Value {
    let snapshot = storage
        .prepare_relocation_snapshot(&crate::test_support::never_cancelled)
        .unwrap();
    let operation = Uuid::new_v4().to_string();
    b.begin_move(
        &operation,
        &Uuid::new_v4().to_string(),
        target,
        snapshot.manifest_hash(),
        b.view().unwrap().revision,
    )
    .unwrap();
    let mut p = b.pending_placement_for_test(&operation, &snapshot).unwrap();
    p.copy(&snapshot, &crate::test_support::never_cancelled)
        .unwrap();
    let h = snapshot
        .prepare_control_handoff(&crate::test_support::never_cancelled)
        .unwrap();
    let control: serde_json::Value = serde_json::from_slice(h.bytes()).unwrap();
    p.install_history(&h, &crate::test_support::never_cancelled)
        .unwrap();
    p.inspect_deletion_handoff(&h, &crate::test_support::never_cancelled)
        .unwrap()
        .require_clean()
        .unwrap();
    let confirmation = p.confirmation_id_for_test().to_owned();
    let selected = p
        .activate_for_restart(
            &h,
            &confirmation,
            b.view().unwrap().revision,
            &crate::test_support::never_cancelled,
        )
        .unwrap();
    assert_eq!(selected.meeting_root, target);
    assert!(selected.restart_required && storage.restart_required());
    control
}

fn inspect_synthetic_copy(
    storage: &Storage,
) -> crate::storage::deletion::relocation::receiver::Report {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let config = base.join("config");
    let app_data = base.join("app-data");
    let initial = Bootstrap::open(&config, &app_data).unwrap();
    let seed = crate::storage::Storage::open(initial.root().to_owned()).unwrap();
    initial.initialize_for_test(&seed).unwrap();
    drop(seed);
    drop(initial);
    crate::bootstrap::set_test_root(&config, &app_data, storage.root());
    let bootstrap = Bootstrap::open(&config, &app_data).unwrap();
    bootstrap.initialize_for_test(storage).unwrap();
    let target = base.join("copy");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&target)
        .unwrap();
    let snapshot = storage
        .prepare_relocation_snapshot(&crate::test_support::never_cancelled)
        .unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    bootstrap
        .begin_move(
            &operation,
            &uuid::Uuid::new_v4().to_string(),
            &target,
            snapshot.manifest_hash(),
            0,
        )
        .unwrap();
    let mut placement = bootstrap
        .pending_placement_for_test(&operation, &snapshot)
        .unwrap();
    placement
        .copy(&snapshot, &crate::test_support::never_cancelled)
        .unwrap();
    let handoff = snapshot
        .prepare_control_handoff(&crate::test_support::never_cancelled)
        .unwrap();
    placement
        .install_history(&handoff, &crate::test_support::never_cancelled)
        .unwrap();
    let before = std::fs::read(target.join("meetings.sqlite3")).unwrap();
    let registry_before = std::fs::read(target.join(".mon-scratch.sqlite3")).unwrap();
    let report = placement
        .inspect_deletion_handoff(&handoff, &crate::test_support::never_cancelled)
        .unwrap();
    report.require_clean().unwrap();
    assert_eq!(
        std::fs::read(target.join("meetings.sqlite3")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read(target.join(".mon-scratch.sqlite3")).unwrap(),
        registry_before
    );
    assert_eq!(bootstrap.view().unwrap().meeting_root, storage.root());
    report
}
