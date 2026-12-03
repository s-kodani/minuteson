use super::*;
use crate::bootstrap::Bootstrap;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;

fn pending(storage: &Storage) -> (String, String, String, FileIdentity) {
    let meeting = storage.create_meeting("単一WAVの未完了録音").unwrap().id;
    let owner = uuid::Uuid::new_v4().to_string();
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE meetings SET source_type='recording',lifecycle='recording' WHERE id=?1",
            [&meeting],
        )
        .unwrap();
        db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES(?1,?2,'interrupted','system','{}',?1,0,0)",rusqlite::params![owner,meeting]).unwrap();
    }
    let base = format!("meetings/{meeting}/audio/{owner}");
    let path = storage.root.join(&base);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)
        .unwrap();
    let mut file = super::super::private_file(&path.join("recording.wav")).unwrap();
    file.write_all(&mon_core::capture::wav::header(160).unwrap())
        .unwrap();
    file.write_all(&[0; 320]).unwrap();
    file.sync_all().unwrap();
    let recorded = file_identity(&Identity::file(&file).unwrap()).unwrap();
    let bytes=serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"ownerId":owner,"fileName":"recording.wav","device":recorded.0,"inode":recorded.1,"birthNanoseconds":recorded.2})).unwrap();
    let mut reservation = super::super::private_file(&path.join("single-wav-owner.json")).unwrap();
    reservation.write_all(&bytes).unwrap();
    reservation.sync_all().unwrap();
    (owner, base, hash(&bytes), recorded)
}
fn move_storage(storage: Storage, config: &Path, legacy: &Path, target: &Path) -> Storage {
    if !config.join("bootstrap.json").exists() {
        crate::bootstrap::set_test_root(config, legacy, storage.root());
    }
    let bootstrap = Bootstrap::open(config, legacy).unwrap();
    bootstrap.initialize(&storage).unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(target)
        .unwrap();
    let snapshot = storage.prepare_relocation_snapshot(&|| false).unwrap();
    let revision = bootstrap.view().unwrap().revision;
    let operation = uuid::Uuid::new_v4().to_string();
    let confirmation = uuid::Uuid::new_v4().to_string();
    bootstrap
        .begin_move(
            &operation,
            &confirmation,
            target,
            snapshot.manifest_hash(),
            revision,
        )
        .unwrap();
    let mut placement = bootstrap.pending_placement(&operation, &snapshot).unwrap();
    placement.copy(&snapshot, &|| false).unwrap();
    let handoff = snapshot.prepare_control_handoff(&|| false).unwrap();
    let control: serde_json::Value = serde_json::from_slice(handoff.bytes()).unwrap();
    assert_eq!(control["version"], 6);
    assert_eq!(
        control["wav_history"]["claims"].as_array().unwrap().len(),
        1
    );
    placement.install_history(&handoff, &|| false).unwrap();
    placement
        .activate_for_restart(&handoff, &confirmation, revision + 1, &|| false)
        .unwrap();
    drop(placement);
    drop(handoff);
    drop(snapshot);
    drop(storage);
    drop(bootstrap);
    let bootstrap = Bootstrap::open(config, legacy).unwrap();
    assert_eq!(bootstrap.root(), target);
    bootstrap.open_storage().unwrap()
}
#[test]
fn wav_relocation_startup_accepts_only_a_saved_device_difference() {
    use crate::storage::test_support::relocation_identity::with_change;

    let parent = tempfile::tempdir_in("/private/tmp").unwrap();
    let storage = Storage::open(parent.path().join("source")).unwrap();
    let (owner, base, reservation_hash, recorded) = pending(&storage);
    let config = parent.path().join("config");
    let legacy = parent.path().join("legacy");
    let target = parent.path().join("target");
    let reservation =
        std::fs::read(storage.root.join(&base).join("single-wav-owner.json")).unwrap();
    let storage = with_change("wav", true, || {
        move_storage(storage, &config, &legacy, &target)
    });
    assert!(!storage.data_write_blocked());
    let aliases = storage.wav_history.as_ref().unwrap();
    assert!(aliases
        .effective_identity(&owner, &reservation_hash, recorded)
        .unwrap()
        .is_some());
    assert!(with_change("wav-live", true, || aliases.effective_identity(
        &owner,
        &reservation_hash,
        recorded
    ))
    .is_err());
    assert_eq!(
        std::fs::read(target.join(&base).join("single-wav-owner.json")).unwrap(),
        reservation
    );
    drop(storage);

    let bootstrap = Bootstrap::open(&config, &legacy).unwrap();
    let error = with_change("wav", false, || bootstrap.open_storage())
        .err()
        .expect("inode が違う WAV 履歴を受け付けない");
    assert!(error.contains("WAVの承認した保存元・DBと配置先が一致しません"));
}

#[test]
fn pending_single_wav_relocation_keeps_original_reservation_across_two_cold_moves() {
    let parent = tempfile::tempdir_in("/private/tmp").unwrap();
    let storage = Storage::open(parent.path().join("source")).unwrap();
    let (owner, base, reservation_hash, recorded) = pending(&storage);
    let original = std::fs::read(storage.root.join(&base).join("single-wav-owner.json")).unwrap();
    let config = parent.path().join("config");
    let legacy = parent.path().join("legacy");
    let first = move_storage(storage, &config, &legacy, &parent.path().join("first"));
    let copied = first
        .wav_history
        .as_ref()
        .unwrap()
        .effective_identity(&owner, &reservation_hash, recorded)
        .unwrap()
        .unwrap();
    assert_ne!(copied, recorded);
    assert_eq!(
        std::fs::read(first.root.join(&base).join("single-wav-owner.json")).unwrap(),
        original
    );
    let second = move_storage(first, &config, &legacy, &parent.path().join("second"));
    let aliases = second.wav_history.as_ref().unwrap();
    let current = aliases
        .effective_identity(&owner, &reservation_hash, recorded)
        .unwrap()
        .unwrap();
    assert_ne!(current, copied);
    assert_ne!(current, recorded);
    assert!(aliases
        .effective_identity(&owner, &"a".repeat(64), recorded)
        .is_err());
    assert!(aliases
        .effective_identity(
            &owner,
            &reservation_hash,
            (recorded.0, recorded.1 + 1, recorded.2)
        )
        .is_err());
    let path = second.root.join(&base).join("recording.wav");
    let body = std::fs::read(&path).unwrap();
    std::fs::rename(&path, path.with_extension("original")).unwrap();
    let mut replacement = super::super::private_file(&path).unwrap();
    replacement.write_all(&body).unwrap();
    replacement.sync_all().unwrap();
    assert!(
        aliases
            .effective_identity(&owner, &reservation_hash, recorded)
            .is_err(),
        "same PCM bytes cannot authorize another physical object"
    );
}
