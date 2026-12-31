// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use super::tests::fixture;
use super::*;

fn json(path: &Path, value: &serde_json::Value) {
    std::fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    crate::windows_files::set_private(path).unwrap();
}
fn value(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
pub(super) fn chain(base: &Path, owner: &str, auxiliary_invalid: bool) {
    let path = base.join("recording.wav");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.resize(80 + 3 * 32000, 0);
    bytes[..80].copy_from_slice(&crate::audio::wave::streaming_header(48000).unwrap());
    std::fs::write(path, &bytes).unwrap();
    let mut previous = serde_json::Value::Null;
    for index in 0..3 {
        let pcm = &bytes[80 + index * 32000..80 + (index + 1) * 32000];
        let entry = serde_json::json!({"schemaVersion":1,"ownerId":owner,"sequence":index+1,
            "frameStart":index*16000,"frames":16000,"captureOriginNanoseconds":if auxiliary_invalid {serde_json::json!("unknown")}else{serde_json::json!(1_000_000_000)},
            "pcmSHA256":mon_core::hash::sha256_hex(pcm),"previousEntrySHA256":previous,
            "missingRanges":if auxiliary_invalid {serde_json::json!([[90000,1]])}else{serde_json::json!([])},
            "coverageFrames":if auxiliary_invalid {serde_json::json!([16001,0])}else{serde_json::json!([16000,0])}});
        let encoded = serde_json::to_vec(&entry).unwrap();
        json(&base.join(format!("wav-{:08}.json", index + 1)), &entry);
        previous = mon_core::hash::sha256_hex(encoded).into();
    }
    let mut tip = value(&base.join("single-wav.json"));
    tip["checkpoints"] = 3.into();
    tip["frames"] = 48000.into();
    tip["lastEntrySHA256"] = previous;
    json(&base.join("single-wav.json"), &tip);
}

#[cfg(windows)]
#[test]
#[ignore = "Windows のネイティブ合成試験の実行ファイルが必要"]
fn recovery_verifies_native_capacity_pressure_recordings() {
    let (_root, storage, _, recording) = fixture(true);
    let fixtures = tempfile::tempdir_in(recording).unwrap();
    let binary = std::env::var_os("MON_CAPTURE_PRESSURE_TEST_BINARY").unwrap();
    let result = std::process::Command::new(binary)
        .arg("--pressure-fixtures")
        .arg(fixtures.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (name, frames, missing) in [
        ("mixer", 736_160, None),
        ("storage-time", 1_984_320, Some([1_984_000, 1_984_160])),
        ("storage-bytes", 128_000, None),
        ("storage-jobs", 128_000, None),
        ("acquisition", 68_098, Some([68_096, 68_097])),
    ] {
        let base = fixtures.path().join(name);
        let tip = value(&base.join("single-wav.json"));
        let directory = Directory::open(&base).unwrap();
        let verified = recovery::inspect(
            &storage,
            &directory,
            tip["ownerId"].as_str().unwrap(),
            true,
            &|| false,
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(verified.original_closed && !verified.truncated && verified.diagnostics_known);
        assert_eq!(verified.tip.frames, frames, "{name}");
        assert_eq!(
            verified.missing,
            missing.into_iter().collect::<Vec<_>>(),
            "{name}"
        );
        assert!(verified.omissions.is_empty(), "{name}");
        let wav = std::fs::read(base.join("recording.wav")).unwrap();
        assert_eq!(
            verified.pcm_hash,
            mon_core::hash::sha256_hex(&wav[80..]),
            "{name}"
        );
        assert_eq!(
            verified.full_hash,
            Some(mon_core::hash::sha256_hex(&wav)),
            "{name}"
        );
    }
}

#[test]
fn saved_wav_owner_allows_only_a_macos_device_number_change_during_recovery() {
    let (_root, storage, session, base) = fixture(true);
    let path = base.join("single-wav-owner.json");
    let original = value(&path);
    let directory = Directory::open(&base).unwrap();
    for field in ["device", "inode", "birthNanoseconds"] {
        let mut saved = original.clone();
        saved[field] = serde_json::json!(saved[field].as_u64().unwrap() + 1);
        json(&path, &saved);
        assert!(recovery::inspect(&storage, &directory, &session.id, false, &|| false).is_err());
        assert_eq!(
            recovery::inspect(&storage, &directory, &session.id, true, &|| false).is_ok(),
            cfg!(target_os = "macos") && field == "device",
        );
    }
}

#[test]
fn descriptive_manifest_failures_save_all_verified_pcm() {
    for condition in [
        "missing",
        "json",
        "closure",
        "utc",
        "input",
        "format",
        "errors",
        "duplicate",
        "diagnostics",
    ] {
        let (_root, storage, session, base) = fixture(true);
        let path = base.join("manifest.json");
        let mut manifest = value(&path);
        match condition {
            "missing" => std::fs::remove_file(&path).unwrap(),
            "json" => std::fs::write(&path, b"{broken").unwrap(),
            "duplicate" => {
                std::fs::write(&path, b"{\"schemaVersion\":5,\"schemaVersion\":4}").unwrap()
            }
            _ => {
                match condition {
                    "closure" => manifest["captureEnd"]["systemClosedUs"] = 3_000_000.into(),
                    "utc" => {
                        manifest["captureClock"]["originUtcMs"] = 8_640_000_000_000_000_i64.into()
                    }
                    "input" => manifest["targetPIDs"] = serde_json::json!([999]),
                    "format" => manifest["audioFormat"] = "caf".into(),
                    "diagnostics" => manifest["inputDiagnosticsState"] = "unavailable".into(),
                    "errors" => {
                        manifest["state"] = "failed".into();
                        manifest["errors"] = serde_json::json!(["power release failed"]);
                    }
                    _ => unreachable!(),
                }
                json(&path, &manifest);
            }
        }
        let before = std::fs::read(base.join("recording.wav")).unwrap();
        let saved = storage
            .finalize_available_recording(&session.id, &|| false)
            .unwrap_or_else(|error| panic!("{condition}: {error}"));
        assert_eq!(saved.duration_us, 2_000_000);
        assert_eq!(std::fs::read(base.join("recording.wav")).unwrap(), before);
        if condition == "diagnostics" {
            assert_eq!(
                value(&base.join("canonical-wav.json"))["inputDiagnosticsState"],
                "unavailable"
            );
        }
        assert!(storage
            .recording_save_warning(&session.id)
            .unwrap()
            .is_none());
        storage
            .verify_canonical_audio(&session.meeting_id, &|| false)
            .unwrap();
        if ["missing", "json", "duplicate", "closure", "utc"].contains(&condition) {
            assert_eq!(saved.state, "interrupted");
            assert!(saved.ended_at_utc_ms.is_none());
        }
    }
}

#[test]
fn receipt_diagnostics_and_redundant_tip_totals_do_not_discard_pcm() {
    let (_root, storage, session, base) = fixture(true);
    chain(&base, &session.id, true);
    let mut tip = value(&base.join("single-wav.json"));
    tip["frames"] = "invalid summary".into();
    json(&base.join("single-wav.json"), &tip);
    let saved = storage
        .finalize_available_recording(&session.id, &|| false)
        .unwrap();
    assert_eq!(saved.duration_us, 3_000_000);
    assert_eq!(saved.state, "interrupted");
    let manifest = value(&base.join("canonical-wav.json"));
    assert_eq!(manifest["wavRecovery"]["diagnosticsKnown"], false);
    assert_eq!(manifest["wavRecovery"]["partial"], false);
    assert!(manifest["captureClock"].is_null());
    assert!(storage
        .recording_save_warning(&session.id)
        .unwrap()
        .is_none());
}

#[test]
fn broken_later_evidence_saves_only_the_leading_pcm_and_keeps_every_source_byte() {
    for condition in ["missing", "json", "chain", "pcm", "range"] {
        let (_root, storage, session, base) = fixture(true);
        chain(&base, &session.id, false);
        let second = base.join("wav-00000002.json");
        match condition {
            "missing" => std::fs::remove_file(&second).unwrap(),
            "json" => std::fs::write(&second, b"{broken").unwrap(),
            "pcm" => {
                let mut file = File::options()
                    .write(true)
                    .open(base.join("recording.wav"))
                    .unwrap();
                file.seek(SeekFrom::Start(80 + 32000)).unwrap();
                file.write_all(&[7]).unwrap();
            }
            _ => {
                let mut receipt = value(&second);
                receipt[if condition == "chain" {
                    "previousEntrySHA256"
                } else {
                    "frameStart"
                }] = serde_json::json!(9);
                json(&second, &receipt);
            }
        }
        let original = std::fs::read(base.join("recording.wav")).unwrap();
        let saved = storage
            .finalize_available_recording(&session.id, &|| false)
            .unwrap_or_else(|error| panic!("{condition}: {error}"));
        assert_eq!(saved.duration_us, 1_000_000);
        assert_eq!(saved.state, "interrupted");
        assert!(storage
            .recording_save_warning(&session.id)
            .unwrap()
            .is_some());
        assert_eq!(std::fs::read(base.join("recording.wav")).unwrap(), original);
        let plan = storage
            .verify_canonical_audio(&session.meeting_id, &|| false)
            .unwrap();
        assert_eq!(plan.tracks[0].chunks[0].frames, 16000);
        let path = storage
            .meeting_mix_path(&session.meeting_id, &plan.tracks[0])
            .unwrap();
        assert_ne!(path, base.join("recording.wav"));
        assert_eq!(
            &std::fs::read(&path).unwrap()[80..],
            &original[80..80 + 32000]
        );
        storage
            .finalize_available_recording(&session.id, &|| false)
            .unwrap();
        assert_eq!(
            storage.canonical_audio_plan(&session.meeting_id).unwrap(),
            plan
        );
    }
}

#[test]
fn closed_header_damage_is_repaired_without_changing_pcm() {
    let (_root, storage, session, base) = fixture(true);
    let path = base.join("recording.wav");
    let before = std::fs::read(&path).unwrap();
    let mut file = File::options().write(true).open(&path).unwrap();
    file.write_all(b"BAD!").unwrap();
    drop(file);
    storage
        .finalize_available_recording(&session.id, &|| false)
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn renaming_during_verification_preserves_the_new_name_and_saves_audio() {
    let (_root, storage, session, base) = fixture(true);
    let changed = std::cell::Cell::new(false);
    storage
        .finalize_available_recording(&session.id, &|| {
            if base.join("canonical-wav.json").exists() && !changed.replace(true) {
                let meeting = storage.get_meeting(&session.meeting_id).unwrap().unwrap();
                storage
                    .rename_meeting(&session.meeting_id, "保存中に変更", meeting.lock_version)
                    .unwrap();
            }
            false
        })
        .unwrap();
    assert!(changed.get());
    assert_eq!(
        storage
            .get_meeting(&session.meeting_id)
            .unwrap()
            .unwrap()
            .title,
        "保存中に変更"
    );
}

#[test]
fn unregistered_documents_do_not_block_recovery_and_retries_freeze_the_same_audio() {
    let (_root, storage, session, base) = fixture(true);
    json(
        &base.join("canonical-wav.json"),
        &serde_json::json!({"old":"unregistered"}),
    );
    let once = std::cell::Cell::new(false);
    assert!(storage
        .finalize_available_recording(&session.id, &|| {
            let has_recovery = std::fs::read_dir(&base).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("recovered-wav-")
            });
            has_recovery && !once.replace(true)
        })
        .is_err());
    std::fs::remove_file(base.join("manifest.json")).unwrap();
    storage
        .finalize_available_recording(&session.id, &|| false)
        .unwrap();
    assert_eq!(
        value(&base.join("canonical-wav.json")),
        serde_json::json!({"old":"unregistered"})
    );
    storage
        .verify_canonical_audio(&session.meeting_id, &|| false)
        .unwrap();
}

#[test]
fn same_invocation_completion_reuses_evidence_but_detects_file_changes() {
    let (_root, storage, session, base) = fixture(true);
    let _observations = crate::operation_observation::Scope::enter("recording_save", |_| {});
    let (saved, proof) = storage
        .finalize_single_wav_recording(&session, false, &|| false)
        .unwrap();
    let checked = crate::operation_observation::measurements();
    assert_eq!(checked, (64000, 1));
    assert!(proof.complete(&storage, &saved).unwrap());
    assert_eq!(crate::operation_observation::measurements(), checked);
    let writable = File::options().write(true).open(base.join("recording.wav"));
    #[cfg(not(windows))]
    {
        let mut file = writable.unwrap();
        file.seek(SeekFrom::Start(80)).unwrap();
        file.write_all(&[99]).unwrap();
        assert!(proof.complete(&storage, &saved).is_err());
    }
    #[cfg(windows)]
    {
        assert_eq!(writable.unwrap_err().raw_os_error(), Some(32));
        assert!(proof.complete(&storage, &saved).unwrap());
    }
}

/// 通常の停止の保存は、録音全体を1回だけ読む。
#[test]
fn normal_stop_reads_the_single_generation_once() {
    use super::receipts::test_support::{record_stopped_generation, save};
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    let capture = record_stopped_generation(&storage, 3, 16000);
    let _observations = crate::operation_observation::Scope::enter("recording_save", |_| {});
    assert_eq!(
        save(&storage, &capture),
        std::slice::from_ref(&capture.session_id)
    );
    assert_eq!(crate::operation_observation::measurements(), (96000, 1));
    assert_eq!(
        storage.recording_save_warning(&capture.session_id).unwrap(),
        None
    );
    let session = load_session(&storage.connection.lock().unwrap(), &capture.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(session.state, "saved");
}

/// 世代が1つで照合に失敗した場合: 後半の破損は確認できた所まで保存し、
/// 先頭からの破損は「音声がない」エラーにして、元の音声を変えない。
#[test]
fn a_damaged_single_generation_keeps_its_previous_outcome() {
    use super::receipts::test_support::{record_stopped_generation, save};
    for damaged_block in [1_usize, 0] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let capture = record_stopped_generation(&storage, 3, 16000);
        let path = capture.generation(1).join("recording.wav");
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[80 + damaged_block * 32000] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();
        let saved = save(&storage, &capture);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        if damaged_block == 0 {
            assert!(saved.is_empty());
            assert!(storage.canonical_audio_plan(&capture.meeting_id).is_err());
        } else {
            assert_eq!(saved, std::slice::from_ref(&capture.session_id));
            let plan = storage
                .verify_canonical_audio(&capture.meeting_id, &|| false)
                .unwrap();
            assert_eq!(plan.tracks[0].chunks[0].frames, 16000);
            assert!(storage
                .recording_save_warning(&capture.session_id)
                .unwrap()
                .is_some());
        }
    }
}

/// 確定記録の件数が増えても、フォルダーの確認回数は増えない。
#[test]
fn receipts_are_read_without_reopening_the_folder() {
    use super::receipts::test_support::record_stopped_generation;
    let counts: Vec<_> = [1, 20]
        .into_iter()
        .map(|blocks| {
            let root = tempfile::tempdir().unwrap();
            let storage = Storage::open(root.path().join("store")).unwrap();
            let capture = record_stopped_generation(&storage, blocks, 16);
            let directory = Directory::open(&capture.generation(1)).unwrap();
            let before = crate::storage::publication_files::folder_checks();
            let verified =
                recovery::inspect(&storage, &directory, &capture.session_id, false, &|| false)
                    .unwrap();
            assert_eq!(verified.tip.checkpoints, blocks);
            crate::storage::publication_files::folder_checks() - before
        })
        .collect();
    assert_eq!(counts[0], counts[1]);
}
