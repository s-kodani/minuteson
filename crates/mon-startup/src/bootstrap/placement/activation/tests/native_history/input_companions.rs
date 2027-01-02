//! Real owned cutovers and cold admission; only synthetic closed-recording
//! evidence. No device capture, product launch or portability claim.
use super::*;
use crate::storage::RecordingConfig;
use mon_recording::input_status::journal;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;

/// 以前の版が録音のフォルダーに残した通知の台帳。今の版は中身を読まない。
const NOTICES: &[u8] = b"{\"schemaVersion\":2,\"SYNTHETIC\":\"RETIRED NOTICE LEDGER\"}";
fn retained(directory: &Path, owner: &str) -> Value {
    let history = journal::Reader::pin(directory)
        .unwrap()
        .read(owner)
        .unwrap();
    serde_json::to_value(history).unwrap()
}
fn seed(storage: &Storage) -> (String, String, PathBuf, Vec<u8>, Vec<u8>) {
    let meeting = storage
        .create_meeting("SYNTHETIC CLOSED INPUT COMPANIONS")
        .unwrap()
        .id;
    let owner = storage
        .prepare_recording(
            &meeting,
            &RecordingConfig {
                mode: "system".into(),
                backend: "screencapturekit".into(),
                target_pids: vec![],
                microphone_device_uid: None,
                target_application_identity: None,
            },
            &Uuid::new_v4().to_string(),
        )
        .unwrap()
        .id;
    storage.fail_recording(&owner).unwrap();
    let directory = storage
        .root()
        .join("meetings")
        .join(&meeting)
        .join("audio")
        .join(&owner);
    std::fs::create_dir_all(&directory).unwrap();
    let history =
        |reason: &str| {
            // The producer retains exactly the latest 64 transitions. Two lost
            // transitions therefore require sequence 66 and a complete 3..=66
            // suffix, not an arbitrarily shortened four-transition history.
            let events: Vec<_> = (3_u64..=66).map(|sequence| {
            let interrupted = sequence % 2 == 1;
            json!({"sequence":sequence,"kind":if interrupted {"interrupted"} else {"recovered"},
                "status":{"state":if interrupted {"disconnected"} else {"connected"},
                    "sourceEpoch":sequence,"interruptions":sequence / 2 + sequence % 2,
                    "reason":if interrupted {Some(reason)} else {None}}})
        }).collect();
            json!({"lastSequence":66,"droppedThrough":2,"events":events})
        };
    let stopped = json!({"state":"stopped","sourceEpoch":66,"interruptions":33,"reason":null});
    let journal = serde_json::to_vec(&json!({"schemaVersion":1,"sealed":true,"report":{
        "schemaVersion":3,"ownerId":owner,"revision":201,"microphone":stopped,"system":stopped,
        "microphoneHistory":history("device_disconnected"),"systemHistory":history("stream_stopped")}})).unwrap();
    let manifest = serde_json::to_vec(&json!({"schemaVersion":4,"inputDiagnosticsState":"reported","state":"failed","recordingOwnerId":owner,
        "inputEventJournalPersistence":{"requestedRevision":201,"committedRevision":200,"state":"failed","closed":true}})).unwrap();
    for (name, bytes) in [
        ("input-events.json", &journal),
        ("manifest.json", &manifest),
        ("input-notices.json", &NOTICES.to_vec()),
        ("input-notices.lock", &Vec::new()),
    ] {
        std::fs::write(directory.join(name), bytes).unwrap();
        std::fs::set_permissions(directory.join(name), std::fs::Permissions::from_mode(0o600))
            .unwrap();
    }
    // The synthetic producer suffix must pass the real retained-history reader.
    retained(&directory, &owner);
    (meeting, owner, directory, journal, manifest)
}

#[test]
fn closed_input_companions_two_owned_moves_keep_history_and_retired_notices() {
    let mut f = NativeFixture::new(false, false);
    let (meeting, owner, source, journal, manifest) = seed(f.storage.as_ref().unwrap());
    let unchanged = |directory: &Path| {
        for (name, bytes) in [
            ("input-notices.json", NOTICES),
            ("input-notices.lock", b"".as_slice()),
            ("input-events.json", &journal),
            ("manifest.json", &manifest),
        ] {
            assert_eq!(
                std::fs::read(directory.join(name)).unwrap(),
                bytes,
                "{name}"
            );
        }
    };
    let recording = |root: &Path| {
        root.join("meetings")
            .join(&meeting)
            .join("audio")
            .join(&owner)
    };
    f.select();
    let (b, storage) = f.open();
    let moved = recording(storage.root());
    unchanged(&moved);

    let next = f
        ._base
        .path()
        .join(format!("input-companions-move-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&next)
        .unwrap();
    let next = next.canonicalize().unwrap();
    repeated::select_current(&b, &storage, &next);
    assert!(storage.restart_required());
    unchanged(&moved);
    drop(storage);
    drop(b);

    let (_b, storage) = f.open();
    assert_eq!(storage.root(), next);
    let final_dir = recording(&next);
    unchanged(&final_dir);
    let retained = retained(&final_dir, &owner);
    let producer: Value = serde_json::from_slice(&journal).unwrap();
    assert_eq!(retained["ownerId"], owner);
    assert_eq!(retained["revision"], 201);
    assert_eq!(retained["sealed"], true);
    assert_eq!(
        retained["microphoneHistory"],
        producer["report"]["microphoneHistory"]
    );
    assert_eq!(
        retained["systemHistory"],
        producer["report"]["systemHistory"]
    );
    assert!(retained.get("microphone").is_none());
    assert!(retained.get("reportAgeMs").is_none());
    unchanged(&source);
    assert!(!final_dir.join("microphone.caf").exists());
    assert!(!final_dir.join("system.caf").exists());
    assert_eq!(storage.get_meeting(&meeting).unwrap().unwrap().id, meeting);
    storage
        .create_meeting("CURRENT ROOT STILL WRITABLE")
        .unwrap();
}

#[test]
fn backup_omits_input_delivery_history_while_owned_moves_keep_native_companions() {
    let mut f = NativeFixture::new(false, false);
    let (_meeting, owner, original_dir, journal, manifest) = seed(f.storage.as_ref().unwrap());
    let storage = f.storage.as_ref().unwrap();
    let relative = original_dir
        .strip_prefix(storage.root())
        .unwrap()
        .to_path_buf();
    let archive = f._base.path().join("current-contents.monbackup");
    storage.create_backup_archive(&archive, &|| false).unwrap();
    let prepared = storage
        .prepare_additive_restore(&archive, &|| false, &|_| {})
        .unwrap();
    let receipt = prepared
        .publish(
            storage,
            &prepared.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    let imported = receipt
        .meeting_ids
        .iter()
        .find(|id| {
            storage.get_meeting(id).unwrap().unwrap().title == "SYNTHETIC CLOSED INPUT COMPANIONS"
        })
        .unwrap()
        .clone();
    let imported_owner: String =
        mon_storage::test_support::database::recording_session_id(storage, &imported);
    // A portable restore never carries the local input diagnostics.
    let no_companions = |root: &Path| {
        let directory = root
            .join("meetings")
            .join(&imported)
            .join("audio")
            .join(&imported_owner);
        for name in [
            "input-events.json",
            "input-notices.json",
            "input-notices.lock",
        ] {
            assert!(!directory.join(name).exists(), "{name}");
        }
    };
    no_companions(storage.root());
    drop(prepared);
    f.select();
    let (b, storage) = f.open();
    for current in [storage.root().join(&relative), original_dir.clone()] {
        assert_eq!(
            std::fs::read(current.join("input-events.json")).unwrap(),
            journal
        );
        assert_eq!(
            std::fs::read(current.join("manifest.json")).unwrap(),
            manifest
        );
    }
    retained(&storage.root().join(&relative), &owner);
    no_companions(storage.root());
    let next = f._base.path().join("current-contents-next");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&next)
        .unwrap();
    let next = next.canonicalize().unwrap();
    repeated::select_current(&b, &storage, &next);
    drop(storage);
    drop(b);
    let (_b, storage) = f.open();
    assert_eq!(storage.root(), next);
    retained(&storage.root().join(&relative), &owner);
    no_companions(storage.root());
    assert_eq!(
        std::fs::read(storage.root().join(&relative).join("input-events.json")).unwrap(),
        journal
    );
    assert_eq!(
        std::fs::read(original_dir.join("input-events.json")).unwrap(),
        journal
    );
}
