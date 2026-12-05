use mon_startup::bootstrap::Bootstrap;
use mon_storage::storage::Storage;
use mon_storage::test_support::wav_relocation::*;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

fn move_storage(storage: Storage, config: &Path, legacy: &Path, target: &Path) -> Storage {
    if !config.join("bootstrap.json").exists() {
        mon_startup::bootstrap::set_test_root(config, legacy, storage.root());
    }
    let bootstrap = Bootstrap::open(config, legacy).unwrap();
    bootstrap.initialize_for_test(&storage).unwrap();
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
    let mut placement = bootstrap
        .pending_placement_for_test(&operation, &snapshot)
        .unwrap();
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
    let parent = tempfile::tempdir_in("/private/tmp").unwrap();
    let storage = Storage::open(parent.path().join("source")).unwrap();
    let (owner, base, reservation_hash, recorded) = pending(&storage);
    let config = parent.path().join("config");
    let legacy = parent.path().join("legacy");
    let target = parent.path().join("target");
    let reservation =
        std::fs::read(storage.root().join(&base).join("single-wav-owner.json")).unwrap();
    let storage = with_change("wav", true, || {
        move_storage(storage, &config, &legacy, &target)
    });
    assert!(!storage.data_write_blocked());
    let aliases = aliases(&storage);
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
    let original = std::fs::read(storage.root().join(&base).join("single-wav-owner.json")).unwrap();
    let config = parent.path().join("config");
    let legacy = parent.path().join("legacy");
    let first = move_storage(storage, &config, &legacy, &parent.path().join("first"));
    let copied = aliases(&first)
        .effective_identity(&owner, &reservation_hash, recorded)
        .unwrap()
        .unwrap();
    assert_ne!(copied, recorded);
    assert_eq!(
        std::fs::read(first.root().join(&base).join("single-wav-owner.json")).unwrap(),
        original
    );
    let second = move_storage(first, &config, &legacy, &parent.path().join("second"));
    let aliases = aliases(&second);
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
    let path = second.root().join(&base).join("recording.wav");
    let body = std::fs::read(&path).unwrap();
    std::fs::rename(&path, path.with_extension("original")).unwrap();
    let mut replacement = private_file(&path).unwrap();
    replacement.write_all(&body).unwrap();
    replacement.sync_all().unwrap();
    assert!(
        aliases
            .effective_identity(&owner, &reservation_hash, recorded)
            .is_err(),
        "same PCM bytes cannot authorize another physical object"
    );
}
