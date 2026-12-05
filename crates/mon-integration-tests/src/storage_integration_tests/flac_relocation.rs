use mon_storage::storage::Storage;
use mon_storage::test_support::flac_relocation::*;
use serde_json::Value;
use uuid::Uuid;

fn relocate_pending(storage: Storage, plan_name: &str) -> (tempfile::TempDir, Storage) {
    use mon_startup::bootstrap::Bootstrap;
    let source = storage.root().to_owned();
    let control = tempfile::tempdir().unwrap();
    let control_root = control.path().canonicalize().unwrap();
    let config = control_root.join("config");
    let target = control_root.join("target");
    mon_startup::bootstrap::set_test_root(&config, &config.join("fixture-app-data"), &source);
    let bootstrap = Bootstrap::open(&config, &source).unwrap();
    bootstrap.initialize_for_test(&storage).unwrap();
    mon_native::fs::private_directories(&target, false).unwrap();
    let snapshot = storage.prepare_relocation_snapshot(&|| false).unwrap();
    let revision = bootstrap.view().unwrap().revision;
    let operation = Uuid::new_v4().to_string();
    let confirmation = Uuid::new_v4().to_string();
    bootstrap
        .begin_move(
            &operation,
            &confirmation,
            &target,
            snapshot.manifest_hash(),
            revision,
        )
        .unwrap();
    let mut placement = bootstrap
        .pending_placement_for_test(&operation, &snapshot)
        .unwrap();
    placement.copy(&snapshot, &|| false).unwrap();
    let handoff = snapshot.prepare_control_handoff(&|| false).unwrap();
    let document: Value = serde_json::from_slice(handoff.bytes()).unwrap();
    assert!(document["flac_history"]["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .any(|workspace| workspace["name"] == plan_name));
    placement.install_history(&handoff, &|| false).unwrap();
    placement
        .activate_for_restart(&handoff, &confirmation, revision + 1, &|| false)
        .unwrap();
    drop(placement);
    drop(handoff);
    drop(snapshot);
    drop(bootstrap);
    drop(storage);
    let bootstrap = Bootstrap::open(&config, &source).unwrap();
    let reopened = bootstrap.open_storage().unwrap();
    assert_eq!(reopened.root(), target);
    (control, reopened)
}

#[test]
fn completed_prefix_native_relocation_resumes_same_plan_and_chunk_ids() {
    let fixture = compact_fixture(false);
    for lane in ["microphone", "system"] {
        std::fs::remove_file(fixture.base.join(format!("{lane}.caf"))).unwrap();
    }
    drop(legacy_completed_publication(
        &fixture.storage,
        &fixture.session.id,
    ));
    fixture
        .storage
        .interrupt_recording(&fixture.session.id)
        .unwrap();
    let source = fixture.storage.root().to_owned();
    let relative = fixture.base.strip_prefix(&source).unwrap().to_owned();
    let plan_bytes = std::fs::read(fixture.base.join(COMPLETED_PLAN)).unwrap();
    let plan = read_plan(&plan_bytes);
    let (_control, reopened) = relocate_pending(fixture.storage, COMPLETED_PLAN);
    let target = reopened.root().to_owned();
    let resumed = legacy_completed_publication(&reopened, &fixture.session.id);
    resumed.verify(&reopened).unwrap();
    drop(resumed);
    let rebound = read_plan(
        &std::fs::read(mon_native::fs::join(&target, &relative).join(COMPLETED_PLAN)).unwrap(),
    );
    assert_eq!(rebound, plan);
    assert_eq!(
        std::fs::read(mon_native::fs::join(&target, &relative).join(COMPLETED_PLAN)).unwrap(),
        plan_bytes
    );
    assert_eq!(
        recover_completed_recordings(&reopened).unwrap(),
        vec![fixture.session.id.clone()]
    );
    let canonical = reopened
        .verify_canonical_audio(&fixture.session.meeting_id, &|| false)
        .unwrap();
    assert_eq!(canonical.tracks.len(), 1);
    assert_eq!(canonical.tracks[0].kind, "processed");
    assert_eq!(
        std::fs::read(mon_native::fs::join(&target, &relative).join(COMPLETED_PLAN)).unwrap(),
        plan_bytes
    );
}

#[test]
fn partial_prefix_native_relocation_preserves_legacy_plan_before_direct_wav_rescue() {
    let fixture = partial_fixture();
    let review = review_partial_recording(&fixture.storage, &fixture.session.id).unwrap();
    drop(legacy_partial_publication(&fixture.storage, &review).unwrap());
    drop(review);
    let source = fixture.storage.root().to_owned();
    let relative = fixture.base.strip_prefix(&source).unwrap().to_owned();
    let plan_bytes = std::fs::read(fixture.base.join(PARTIAL_PLAN)).unwrap();
    let plan = read_plan(&plan_bytes);
    let (_control, reopened) = relocate_pending(fixture.storage, PARTIAL_PLAN);
    let review = review_partial_recording(&reopened, &fixture.session.id).unwrap();
    assert!(recover_partial_recording(&reopened, &review, false).is_err());
    let publication = legacy_partial_publication(&reopened, &review).unwrap();
    publication.verify(&reopened).unwrap();
    drop(publication);
    let relocated_plan = mon_native::fs::join(reopened.root(), &relative).join(PARTIAL_PLAN);
    let resumed = read_plan(&std::fs::read(&relocated_plan).unwrap());
    assert_eq!(resumed, plan);
    assert_eq!(std::fs::read(&relocated_plan).unwrap(), plan_bytes);
    let result = recover_partial_recording(&reopened, &review, true).unwrap();
    assert_eq!(result.state, "interrupted");
    assert_eq!(result.ended_at_utc_ms, None);
    let canonical = reopened
        .verify_canonical_audio(&fixture.session.meeting_id, &|| false)
        .unwrap();
    assert_eq!(canonical.tracks.len(), 1);
    assert_eq!(canonical.tracks[0].kind, "processed");
    assert_eq!(std::fs::read(&relocated_plan).unwrap(), plan_bytes);
}
