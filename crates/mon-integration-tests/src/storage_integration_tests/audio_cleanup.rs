use mon_storage::storage::Storage;
use mon_storage::test_support::audio_cleanup::{
    finish_pending_meeting_audio, fixture, publish_single_wav, wav,
};
use std::path::Path;
use uuid::Uuid;

fn move_pending_cleanup(storage: Storage, config: &Path, legacy: &Path, target: &Path) -> Storage {
    use mon_startup::bootstrap::Bootstrap;
    if !config.join("bootstrap.json").exists() {
        mon_startup::bootstrap::set_test_root(
            config,
            &config.join("fixture-app-data"),
            storage.root(),
        );
    }
    let bootstrap = Bootstrap::open(config, legacy).unwrap();
    bootstrap.initialize_for_test(&storage).unwrap();
    mon_native::fs::private_directories(target, true).unwrap();
    let snapshot = storage.prepare_relocation_snapshot(&|| false).unwrap();
    let revision = bootstrap.view().unwrap().revision;
    let operation = Uuid::new_v4().to_string();
    let confirmation = Uuid::new_v4().to_string();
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
    placement.install_history(&handoff, &|| false).unwrap();
    placement
        .activate_for_restart(&handoff, &confirmation, revision + 1, &|| false)
        .unwrap();
    drop(placement);
    drop(handoff);
    drop(snapshot);
    drop(storage);
    drop(bootstrap);
    Bootstrap::open(config, legacy)
        .unwrap()
        .open_storage()
        .unwrap()
}

#[test]
fn pending_cleanup_resumes_after_repeated_native_moves_and_cold_reopens() {
    use mon_startup::bootstrap::Bootstrap;
    let (_temp, storage, meeting, originals) = fixture();
    let owner = storage.begin_meeting_work(&meeting, "job", None).unwrap();
    assert!(publish_single_wav(&storage, &meeting, &|| false, &|_, _| {}).is_err());
    drop(owner);
    let before = std::fs::read(wav(&storage, &meeting)).unwrap();
    let control = tempfile::tempdir().unwrap();
    let root = control.path().canonicalize().unwrap();
    let config = root.join("config");
    let source = storage.root().to_owned();
    let relative: Vec<_> = originals
        .iter()
        .map(|p| p.strip_prefix(&source).unwrap().to_owned())
        .collect();
    let storage = move_pending_cleanup(storage, &config, &source, &root.join("first"));
    let storage = move_pending_cleanup(storage, &config, &source, &root.join("second"));
    assert!(publish_single_wav(
        &storage,
        &meeting,
        &|| relative.iter().any(|p| !storage.root().join(p).exists()),
        &|_, _| panic!("must reuse WAV after relocation")
    )
    .is_err());
    assert!(relative.iter().any(|p| !storage.root().join(p).exists()));
    assert!(relative.iter().any(|p| storage.root().join(p).exists()));
    drop(storage);
    let storage = Bootstrap::open(&config, &source)
        .unwrap()
        .open_storage()
        .unwrap();
    finish_pending_meeting_audio(&storage).unwrap();
    assert!(relative.iter().all(|p| !storage.root().join(p).exists()));
    assert_eq!(std::fs::read(wav(&storage, &meeting)).unwrap(), before);
    drop(storage);
    let storage = Bootstrap::open(&config, &source)
        .unwrap()
        .open_storage()
        .unwrap();
    finish_pending_meeting_audio(&storage).unwrap();
    assert_eq!(std::fs::read(wav(&storage, &meeting)).unwrap(), before);
    assert!(originals.iter().all(|p| p.is_file()));
}

#[test]
fn native_move_never_authorizes_same_content_replacement() {
    let (_temp, storage, meeting, originals) = fixture();
    let owner = storage.begin_meeting_work(&meeting, "job", None).unwrap();
    assert!(publish_single_wav(&storage, &meeting, &|| false, &|_, _| {}).is_err());
    drop(owner);
    let relative = originals[0]
        .strip_prefix(storage.root())
        .unwrap()
        .to_owned();
    let source = storage.root().to_owned();
    let control = tempfile::tempdir().unwrap();
    let root = control.path().canonicalize().unwrap();
    let storage =
        move_pending_cleanup(storage, &root.join("config"), &source, &root.join("target"));
    let path = storage.root().join(relative);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::rename(&path, path.with_extension("held")).unwrap();
    std::fs::write(&path, bytes).unwrap();
    assert!(finish_pending_meeting_audio(&storage).is_err());
    assert!(path.is_file());
    assert!(wav(&storage, &meeting).is_file());
}
