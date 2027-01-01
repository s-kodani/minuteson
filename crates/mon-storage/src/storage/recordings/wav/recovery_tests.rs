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
        mon_native::file_verification::take_hashed_sizes();
        let saved = storage
            .finalize_available_recording(&session.id, &|| false)
            .unwrap_or_else(|error| panic!("{condition}: {error}"));
        // 救出した WAV（80バイトのヘッダーと32000バイトの PCM）は、書いた後に1回だけ読む。
        let sizes = mon_native::file_verification::take_hashed_sizes();
        assert_eq!(
            sizes.iter().filter(|size| **size == 32080).count(),
            1,
            "{condition}: {sizes:?}"
        );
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

/// 起動し直した後の復旧と同じ呼び出し。
#[cfg(test)]
fn recover(storage: &Storage, session: &str) -> Vec<String> {
    storage
        .recover_recordings_observed_for(Some(session), &|_| {}, &|_| {})
        .unwrap()
}
#[cfg(test)]
fn canonical_bytes(storage: &Storage, meeting: &str) -> Vec<u8> {
    let plan = storage.verify_canonical_audio(meeting, &|| false).unwrap();
    std::fs::read(storage.meeting_mix_path(meeting, &plan.tracks[0]).unwrap()).unwrap()
}
/// 合成録音の世代は、16フレームの区間ごとに値が 1000, 1001 と変わる。
#[cfg(test)]
fn blocks(values: &[i16]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes().repeat(16))
        .collect()
}
#[cfg(test)]
const SPLIT: [i64; 3] = [0, 2_000_000, 4_000_000];

/// 分かれた録音の復旧は、元の音声を各1回、つないだ音声を書いた後に1回だけ読む。
#[test]
fn split_recovery_reads_each_source_once_and_the_joined_audio_once() {
    use super::receipts::test_support::record_generations;
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    let capture = record_generations(&storage, &SPLIT);
    let _observations = crate::operation_observation::Scope::enter("recording_save", |_| {});
    assert_eq!(
        recover(&storage, &capture.session_id),
        std::slice::from_ref(&capture.session_id)
    );
    // 元の音声は 32 フレーム×3世代、つないだ音声は 96 フレーム（各2バイト）。
    assert_eq!(crate::operation_observation::measurements().0, 192 + 192);
    for generation in 1..=3 {
        assert!(!capture
            .generation(generation)
            .join("recording.wav")
            .exists());
    }
    assert_eq!(
        &canonical_bytes(&storage, &capture.meeting_id)[80..],
        blocks(&[1000, 1001, 1000, 1001, 1000, 1001])
    );
}

/// 途中の世代の PCM が壊れている場合: 壊れた区間の手前までを採用し、
/// 後の世代との間は無音にする。壊れた世代の原音声は残す。
#[test]
fn a_damaged_middle_generation_keeps_the_verified_part_and_its_source() {
    use super::receipts::test_support::record_generations;
    for (damaged_block, expected) in [
        (1_usize, blocks(&[1000, 1001, 1000, 0, 1000, 1001])),
        (0, blocks(&[1000, 1001, 0, 0, 1000, 1001])),
    ] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let capture = record_generations(&storage, &SPLIT);
        let damaged = capture.generation(2).join("recording.wav");
        let mut bytes = std::fs::read(&damaged).unwrap();
        bytes[80 + damaged_block * 32] ^= 0xff;
        std::fs::write(&damaged, &bytes).unwrap();
        assert_eq!(
            recover(&storage, &capture.session_id),
            std::slice::from_ref(&capture.session_id)
        );
        assert_eq!(
            &canonical_bytes(&storage, &capture.meeting_id)[80..],
            expected
        );
        assert_eq!(std::fs::read(&damaged).unwrap(), bytes);
        assert!(!capture.generation(1).join("recording.wav").exists());
        assert!(!capture.generation(3).join("recording.wav").exists());
        assert!(storage
            .recording_save_warning(&capture.session_id)
            .unwrap()
            .is_some());
        let evidence = value(
            &super::receipts::test_support::canonical_directory(&storage, &capture.meeting_id)
                .join("generation-evidence.json"),
        );
        let second = &evidence["generations"][1];
        if damaged_block == 0 {
            assert_eq!(second["failure"], "録音WAVの確定PCMが変更されています");
        } else {
            assert_eq!(second["sourceFrames"], 16);
            assert_eq!(second["truncated"], true);
            assert_eq!(
                second["pcmSHA256"],
                mon_core::hash::sha256_hex(blocks(&[1000]))
            );
        }
        assert_eq!(
            evidence["generations"][2]["gapFrames"],
            if damaged_block == 0 { 32 } else { 16 }
        );
    }
}

/// DB へ登録した直後で、元の音声を消す前に終了した状態を作る。
#[cfg(test)]
fn interrupt_before_cleanup(storage: &Storage, session: &str) {
    let committed = || {
        storage.connection.try_lock().is_ok_and(|db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM meeting_audio_commits)",
                [],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
        })
    };
    assert!(storage
        .finalize_available_recording(session, &committed)
        .is_err());
}

#[test]
fn a_damaged_joined_audio_found_on_resume_deletes_no_source() {
    use super::receipts::test_support::record_generations;
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    let capture = record_generations(&storage, &SPLIT);
    interrupt_before_cleanup(&storage, &capture.session_id);
    let sources: Vec<_> = (1..=3)
        .map(|number| capture.generation(number).join("recording.wav"))
        .collect();
    let ledger: Vec<serde_json::Value> = serde_json::from_str(
        &storage
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT cleanup_json FROM meeting_audio_commits", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ledger.len(), 3);
    for (entry, source) in ledger.iter().zip(&sources) {
        let bytes = std::fs::read(source).unwrap();
        assert_eq!(entry["bytes"], bytes.len());
        assert_eq!(entry["hash"], mon_core::hash::sha256_hex(&bytes));
    }
    let joined = super::receipts::test_support::canonical_directory(&storage, &capture.meeting_id)
        .join("recording.wav");
    drop(storage);
    let mut bytes = std::fs::read(&joined).unwrap();
    bytes[80] ^= 0xff;
    std::fs::write(&joined, &bytes).unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    assert!(recover(&storage, &capture.session_id).is_empty());
    assert!(sources.iter().all(|source| source.is_file()));
}

/// どこで中断しても、次の起動の復旧で同じ音声になる。
#[test]
fn recovery_interrupted_at_any_step_keeps_all_audio() {
    use super::receipts::test_support::record_generations;
    let expected = blocks(&[1000, 1001, 1000, 1001]);
    let mut completed = false;
    for limit in 0..200 {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let capture = record_generations(&storage, &SPLIT[..2]);
        let calls = std::cell::Cell::new(0);
        let first = storage.finalize_available_recording(&capture.session_id, &|| {
            calls.set(calls.get() + 1);
            calls.get() > limit
        });
        if first.is_ok() {
            completed = true;
        } else {
            recover(&storage, &capture.session_id);
        }
        assert_eq!(
            &canonical_bytes(&storage, &capture.meeting_id)[80..],
            expected,
            "interrupted at {limit}"
        );
        if completed {
            break;
        }
    }
    assert!(completed);
}

/// 補助プロセスが起動し直した録音の停止は、録音の長さで同期の回数が変わらない。
#[test]
fn joining_generations_syncs_a_fixed_number_of_times() {
    use super::receipts::test_support::record_generations_of;
    let synced = |blocks: u32| {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        // 16,000 フレームの区間 4 つで、結合後の確定記録が 1 件になる。
        let capture = record_generations_of(&storage, &[0, 0], blocks, 16000);
        crate::native_fs::take_synced();
        storage
            .finalize_available_recording(&capture.session_id, &|| false)
            .unwrap();
        let count = crate::native_fs::take_synced().len();
        let plan = storage
            .verify_canonical_audio(&capture.meeting_id, &|| false)
            .unwrap();
        assert_eq!(plan.tracks[0].chunks[0].frames, i64::from(blocks) * 32000);
        count
    };
    // 結合後の確定記録は 2 件と 16 件。
    let (short, long) = (synced(4), synced(32));
    assert!(short > 0);
    assert_eq!(short, long);
}

/// 結合済みの音声のフォルダー。
#[cfg(test)]
fn assembled_folder(base: &Path) -> Option<PathBuf> {
    std::fs::read_dir(base)
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("capture-assembled-")
        })
        .map(|entry| entry.path())
}

/// 結合して公開文書を書いた後、登録の直前で止めた録音。
#[cfg(test)]
fn interrupted_before_registration(
    storage: &Storage,
    capture: &super::receipts::test_support::Capture,
) -> PathBuf {
    let stopped = storage.finalize_available_recording(&capture.session_id, &|| {
        assembled_folder(&capture.base)
            .is_some_and(|folder| folder.join("canonical-wav.json").exists())
    });
    assert_eq!(stopped.unwrap_err(), "録音WAVの登録を停止しました");
    assembled_folder(&capture.base).unwrap()
}

/// 電源断の後の状態。同期していない確定記録は、空になるか残らない。
#[cfg(test)]
fn damage(folder: &Path, case: &str) {
    match case {
        "all receipts empty" => {
            for number in 1..=2 {
                let path = folder.join(format!("wav-{number:08}.json"));
                std::fs::write(path, b"").unwrap();
            }
        }
        "last receipt empty" => std::fs::write(folder.join("wav-00000002.json"), b"").unwrap(),
        "last receipt missing" => std::fs::remove_file(folder.join("wav-00000002.json")).unwrap(),
        "audio" => {
            let path = folder.join("recording.wav");
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[80] ^= 0xff;
            std::fs::write(path, bytes).unwrap();
        }
        _ => unreachable!(),
    }
}

/// 名前と内容。
#[cfg(test)]
fn contents(folder: &Path) -> std::collections::BTreeMap<std::ffi::OsString, Vec<u8>> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| (entry.file_name(), std::fs::read(entry.path()).unwrap()))
        .collect()
}

/// 合成録音の2世代を、確定記録が2件になる長さで作る。
#[cfg(test)]
fn two_long_generations(storage: &Storage) -> (super::receipts::test_support::Capture, Vec<u8>) {
    let capture = super::receipts::test_support::record_generations_of(storage, &[0, 0], 4, 16000);
    let mut expected = Vec::new();
    for _ in 0..2 {
        let path = capture.generation(1).join("recording.wav");
        expected.extend_from_slice(&std::fs::read(path).unwrap()[80..]);
    }
    (capture, expected)
}

/// 登録前に結合済みの音声が壊れていたら、元の世代の録音から結合し直す。
#[test]
fn a_damaged_unregistered_assembly_is_joined_again() {
    for case in [
        "all receipts empty",
        "last receipt empty",
        "last receipt missing",
        "audio",
        "stopped while discarding",
    ] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let (capture, expected) = two_long_generations(&storage);
        let folder = interrupted_before_registration(&storage, &capture);
        if case == "stopped while discarding" {
            // 名前を戻して中身の一部を消したところで止まった状態。
            let key = value(&folder.join("assembly-intent.json"))["key"]
                .as_str()
                .unwrap()
                .to_owned();
            let pending = capture.base.join(format!(".capture-assembly-{key}.part"));
            std::fs::rename(&folder, &pending).unwrap();
            std::fs::remove_file(pending.join("generation-evidence.json")).unwrap();
        } else {
            damage(&folder, case);
        }
        assert_eq!(
            recover(&storage, &capture.session_id),
            std::slice::from_ref(&capture.session_id),
            "{case}"
        );
        assert_eq!(
            &canonical_bytes(&storage, &capture.meeting_id)[80..],
            expected,
            "{case}"
        );
    }
}

/// 元の世代の録音がそろわないときは、壊れた結合済みの音声を消さない。
#[test]
fn a_damaged_assembly_is_kept_without_every_source() {
    for case in [
        "silent generation",
        "changed source",
        "unknown file",
        "registered",
    ] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let (capture, _) = two_long_generations(&storage);
        if case == "silent generation" {
            // 起動した直後に終わった補助プロセスの世代。音声も確定位置もない。
            crate::storage::recording_generations::allocate(&capture.base, &capture.session_id)
                .unwrap();
        }
        let folder = interrupted_before_registration(&storage, &capture);
        damage(&folder, "last receipt empty");
        match case {
            "changed source" => {
                let path = capture.generation(2).join("recording.wav");
                let mut bytes = std::fs::read(&path).unwrap();
                bytes[80] ^= 0xff;
                std::fs::write(path, bytes).unwrap();
            }
            "unknown file" => std::fs::write(folder.join("note.txt"), b"mine").unwrap(),
            "registered" => {
                storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE recording_sessions SET audio_manifest_hash=printf('%064d',0)",
                        [],
                    )
                    .unwrap();
            }
            _ => {}
        }
        let before = contents(&folder);
        let base = Directory::open(&capture.base).unwrap();
        let result = super::generations::assemble(
            &storage,
            &capture.session_id,
            &capture.meeting_id,
            &base,
            true,
            &|| false,
        );
        match case {
            // 変わった元の音声は、残った分で別の結合を作る。前の結合は残る。
            "changed source" => {
                let relative = result.unwrap().unwrap().relative;
                assert_ne!(capture.base.join(relative), folder);
            }
            "unknown file" => assert_eq!(
                result.err().unwrap(),
                "所有を確認できない録音結合ファイルがあります"
            ),
            _ => assert_eq!(
                result.err().unwrap(),
                "録音世代の結合済み PCM が一致しません",
                "{case}"
            ),
        }
        assert_eq!(contents(&folder), before, "{case}");
        for generation in [1, 2] {
            assert!(
                capture
                    .generation(generation)
                    .join("recording.wav")
                    .is_file(),
                "{case}"
            );
        }
    }
}

/// 登録の時点で、確定記録を除く結合の結果は同期済み。
#[test]
fn the_assembled_audio_is_synced_before_registration() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    let (capture, _) = two_long_generations(&storage);
    crate::native_fs::take_synced();
    let folder = interrupted_before_registration(&storage, &capture);
    let synced = crate::native_fs::take_synced();
    let id = |path: &Path| {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let metadata = crate::native_fs::symlink_metadata(path).unwrap();
        (metadata.dev(), metadata.ino())
    };
    let position = |wanted: (u64, u64)| synced.iter().rposition(|id| *id == wanted);
    let folder_synced = position(id(&folder)).unwrap();
    for name in [
        "recording.wav",
        "single-wav.json",
        "single-wav-owner.json",
        "generation-evidence.json",
        "manifest.json",
        "canonical-wav.json",
    ] {
        let file = position(id(&folder.join(name))).unwrap_or_else(|| panic!("{name}"));
        assert!(file < folder_synced, "{name}");
    }
    // 結合済みの名前は、録音のフォルダーを同期して残す。
    assert!(
        position(id(&capture.base)).unwrap() > position(id(&folder.join("manifest.json"))).unwrap()
    );
}

/// どこで中断しても、元の世代の録音が消えるのは登録の後だけ。
#[test]
fn sources_are_removed_only_after_registration() {
    use super::receipts::test_support::record_generations;
    let mut completed = false;
    for limit in 0..200 {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let capture = record_generations(&storage, &SPLIT[..2]);
        let calls = std::cell::Cell::new(0);
        completed = storage
            .finalize_available_recording(&capture.session_id, &|| {
                calls.set(calls.get() + 1);
                calls.get() > limit
            })
            .is_ok();
        let registered: bool = storage
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT audio_manifest_hash IS NOT NULL FROM recording_sessions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let sources = [1, 2]
            .iter()
            .filter(|number| capture.generation(**number).join("recording.wav").is_file())
            .count();
        assert!(registered || sources == 2, "interrupted at {limit}");
        if completed {
            assert_eq!(sources, 0);
            break;
        }
    }
    assert!(completed);
}

/// 異常終了でヘッダーの修復が必要な録音は、照合と修復後の読み直しの2回だけ読む。
#[test]
fn repairing_an_interrupted_wav_reads_it_twice() {
    use super::receipts::test_support::record_stopped_generation;
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    let capture = record_stopped_generation(&storage, 3, 16000);
    let path = capture.generation(1).join("recording.wav");
    File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"unadvertised-tail")
        .unwrap();
    let _observations = crate::operation_observation::Scope::enter("recording_save", |_| {});
    assert_eq!(
        recover(&storage, &capture.session_id),
        std::slice::from_ref(&capture.session_id)
    );
    // 照合が音声本体、修復後の読み直しが 80 バイトのヘッダーを含む。
    assert_eq!(
        crate::operation_observation::measurements().0,
        96000 + 96080
    );
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 80 + 96000);
}

/// つないだ音声の読み戻しで末尾まで確認できないときは、元の音声を消さない。
#[test]
fn an_unreadable_tail_of_the_joined_audio_keeps_every_source() {
    use super::receipts::test_support::record_generations_of;
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    // 合わせて 96000 フレームで、結合後は 2 区間になる。
    let capture = record_generations_of(&storage, &[0, 0], 3, 16000);
    let changed = std::cell::Cell::new(false);
    storage
        .finalize_available_recording(&capture.session_id, &|| {
            let joined = std::fs::read_dir(&capture.base)
                .unwrap()
                .map(|entry| entry.unwrap())
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("capture-assembled-")
                });
            if let Some(joined) = joined {
                if !changed.replace(true) {
                    std::fs::write(joined.path().join("wav-00000002.json"), b"{}").unwrap();
                }
            }
            false
        })
        .unwrap();
    assert!(changed.get());
    let plan = storage
        .verify_canonical_audio(&capture.meeting_id, &|| false)
        .unwrap();
    assert_eq!(plan.tracks[0].chunks[0].frames, 64000);
    for generation in [1, 2] {
        assert!(capture
            .generation(generation)
            .join("recording.wav")
            .is_file());
    }
}

/// 所有の記録の1項目を、保存した時と違う値にする。
/// macOS は OS の再起動でデバイス番号が変わることがある。
#[cfg(all(test, target_os = "macos"))]
fn change_saved_owner(directory: &Path, field: &str) {
    let path = directory.join("single-wav-owner.json");
    let mut saved = value(&path);
    saved[field] = serde_json::json!(saved[field].as_u64().unwrap() + 1);
    json(&path, &saved);
}

/// 結合済みの音声のフォルダー。
#[cfg(all(test, target_os = "macos"))]
fn joined_folder(base: &Path) -> Option<PathBuf> {
    std::fs::read_dir(base)
        .unwrap()
        .map(|entry| entry.unwrap())
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("capture-assembled-")
        })
        .map(|entry| entry.path())
}

/// 世代が1つ・複数・結合の後で中断した録音。どれも所有の記録が残っている。
#[cfg(all(test, target_os = "macos"))]
fn interrupted_generation_recording(
    storage: &Storage,
    case: &str,
) -> (
    super::receipts::test_support::Capture,
    Vec<PathBuf>,
    Vec<u8>,
) {
    use super::receipts::test_support::{record_generations, record_stopped_generation};
    let (capture, generations, expected) = match case {
        "single" => (
            record_stopped_generation(storage, 2, 16),
            1,
            blocks(&[1000, 1001]),
        ),
        _ => (
            record_generations(storage, &SPLIT[..2]),
            2,
            blocks(&[1000, 1001, 1000, 1001]),
        ),
    };
    let mut owners: Vec<_> = (1..=generations).map(|n| capture.generation(n)).collect();
    if case == "joined" {
        assert!(storage
            .finalize_available_recording(&capture.session_id, &|| {
                joined_folder(&capture.base).is_some()
            })
            .is_err());
        owners.push(joined_folder(&capture.base).unwrap());
    }
    (capture, owners, expected)
}

/// 再起動でデバイス番号が変わっても復旧し、同じ起動の中で元の音声を整理する。
#[cfg(target_os = "macos")]
#[test]
fn recovery_accepts_a_changed_device_number_of_every_generation_owner() {
    for case in ["single", "split", "joined"] {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().join("store")).unwrap();
        let (capture, owners, expected) = interrupted_generation_recording(&storage, case);
        for directory in &owners {
            change_saved_owner(directory, "device");
        }
        assert_eq!(
            recover(&storage, &capture.session_id),
            std::slice::from_ref(&capture.session_id),
            "{case}"
        );
        assert_eq!(
            &canonical_bytes(&storage, &capture.meeting_id)[80..],
            expected,
            "{case}"
        );
        // 世代が1つの録音は、その音声が正式な音声になるので残る。
        if case != "single" {
            for number in 1..=2 {
                assert!(
                    !capture.generation(number).join("recording.wav").exists(),
                    "{case}"
                );
            }
        }
    }
}

/// 通常の停止はデバイス番号の一致も求める。復旧でも、ファイルIDと作成日時は一致が必要。
#[cfg(target_os = "macos")]
#[test]
fn a_changed_owner_is_rejected_on_stop_and_for_other_identity_fields() {
    for case in ["single", "split", "joined"] {
        for field in ["device", "inode", "birthNanoseconds"] {
            let root = tempfile::tempdir().unwrap();
            let storage = Storage::open(root.path().join("store")).unwrap();
            let (capture, owners, _) = interrupted_generation_recording(&storage, case);
            for directory in &owners {
                change_saved_owner(directory, field);
            }
            if field == "device" {
                assert!(
                    storage
                        .finalize_available_recording(&capture.session_id, &|| false)
                        .is_err(),
                    "{case}"
                );
            } else {
                assert!(
                    recover(&storage, &capture.session_id).is_empty(),
                    "{case} {field}"
                );
            }
            for directory in &owners {
                assert!(directory.join("recording.wav").is_file(), "{case} {field}");
            }
        }
    }
}
