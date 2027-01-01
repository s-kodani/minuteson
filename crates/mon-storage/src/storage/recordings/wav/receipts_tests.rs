use super::test_support::*;
use super::*;
use crate::storage::publication_files::folder_checks;
use std::cell::Cell;
use std::io::{Seek, SeekFrom, Write};

const NEVER: fn() -> bool = || false;

fn store() -> (tempfile::TempDir, Storage) {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().join("store")).unwrap();
    (root, storage)
}

fn reopen(root: &tempfile::TempDir, storage: Storage) -> Storage {
    drop(storage);
    Storage::open(root.path().join("store")).unwrap()
}

fn session(storage: &Storage, capture: &Capture) -> RecordingSession {
    load_session(&storage.connection.lock().unwrap(), &capture.session_id)
        .unwrap()
        .unwrap()
}

fn phase(storage: &Storage, meeting: &str) -> Option<String> {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT phase FROM meeting_audio_commits WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
}

fn recovery_flags(storage: &Storage, meeting: &str) -> (serde_json::Value, serde_json::Value) {
    let source: String = storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_json FROM meeting_audio_commits WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .unwrap();
    let source: serde_json::Value = serde_json::from_str(&source).unwrap();
    (
        source["wavRecovery"]["partial"].clone(),
        source["wavRecovery"]["diagnosticsKnown"].clone(),
    )
}

fn retire(storage: &Storage, meeting: &str) -> ReceiptRetirement {
    storage.retire_idle_wav_receipts(meeting, &NEVER).unwrap()
}

fn removed(count: u64) -> ReceiptRetirement {
    ReceiptRetirement {
        removed: count,
        deferred: false,
    }
}

const DEFERRED: ReceiptRetirement = ReceiptRetirement {
    removed: 0,
    deferred: true,
};

fn files(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn saving_a_recording_retires_only_its_receipts() {
    let (_root, storage) = store();
    let capture = record(&storage, 3, 16000);
    let before = files(&capture.base);
    let audio = std::fs::read(capture.base.join("recording.wav")).unwrap();

    assert_eq!(save(&storage, &capture), vec![capture.session_id.clone()]);

    assert_eq!(session(&storage, &capture).state, "saved");
    assert_eq!(
        phase(&storage, &capture.meeting_id).as_deref(),
        Some("cleaned")
    );
    let mut expected: Vec<_> = before
        .into_iter()
        .filter(|name| !name.starts_with("wav-"))
        .chain(["canonical-wav.json".to_owned()])
        .collect();
    expected.sort();
    assert_eq!(files(&capture.base), expected);
    assert_eq!(
        std::fs::read(capture.base.join("recording.wav")).unwrap(),
        audio
    );
    storage
        .verify_canonical_audio(&capture.meeting_id, &NEVER)
        .unwrap();
}

#[test]
fn retired_receipts_are_not_needed_after_restart_or_retry() {
    let (root, storage) = store();
    let capture = record(&storage, 3, 16000);
    save(&storage, &capture);
    assert!(receipts(&capture.base).is_empty());

    let storage = reopen(&root, storage);
    assert!(storage.recover_completed_recordings().unwrap().is_empty());
    assert_eq!(save(&storage, &capture), vec![capture.session_id.clone()]);
    storage
        .finalize_available_recording(&capture.session_id, &NEVER)
        .unwrap();
    assert!(storage
        .recording_save_complete(&capture.session_id, &capture.meeting_id, &NEVER)
        .unwrap());
}

#[test]
fn a_failed_save_keeps_every_receipt() {
    let (_root, storage) = store();
    let capture = record(&storage, 3, 16000);
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("CREATE TRIGGER reject_wav BEFORE INSERT ON meeting_audio_commits BEGIN SELECT RAISE(ABORT,'synthetic canonical save failure'); END")
        .unwrap();

    assert!(save(&storage, &capture).is_empty());

    assert_eq!(phase(&storage, &capture.meeting_id), None);
    assert_eq!(receipts(&capture.base), [1, 2, 3]);
    assert!(storage.wav_receipt_meetings().unwrap().is_empty());
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    assert_eq!(receipts(&capture.base), [1, 2, 3]);
}

#[test]
fn an_unfinished_recording_keeps_every_receipt() {
    let (_root, storage) = store();
    let capture = record(&storage, 2, 16000);
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    assert_eq!(receipts(&capture.base), [1, 2]);
}

#[test]
fn a_partial_rescue_keeps_every_receipt() {
    let (_root, storage) = store();
    let capture = record(&storage, 3, 16000);
    let mut audio = File::options()
        .write(true)
        .open(capture.base.join("recording.wav"))
        .unwrap();
    audio.seek(SeekFrom::Start(80 + 16000 * 2)).unwrap();
    audio.write_all(&[0x55; 4]).unwrap();
    drop(audio);

    assert_eq!(save(&storage, &capture), vec![capture.session_id.clone()]);

    assert_eq!(recovery_flags(&storage, &capture.meeting_id).0, true);
    assert_eq!(receipts(&capture.base), [1, 2, 3]);
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    assert_eq!(receipts(&capture.base), [1, 2, 3]);
}

#[test]
fn unconfirmed_diagnostics_keep_every_receipt() {
    let (_root, storage) = store();
    let capture = record(&storage, 2, 16000);
    // 取得数が区間を超える診断値。PCM の証拠は正しいまま、連鎖の末尾を更新する。
    let last = capture.base.join("wav-00000002.json");
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&last).unwrap()).unwrap();
    receipt["coverageFrames"] = serde_json::json!([16001, 0]);
    let bytes = serde_json::to_vec(&receipt).unwrap();
    std::fs::write(&last, &bytes).unwrap();
    for name in ["single-wav.json", "manifest.json"] {
        let path = capture.base.join(name);
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let tip = if name == "manifest.json" {
            &mut value["singleWav"]
        } else {
            &mut value
        };
        tip["lastEntrySHA256"] = mon_core::hash::sha256_hex(&bytes).into();
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    }

    assert_eq!(save(&storage, &capture), vec![capture.session_id.clone()]);

    assert_eq!(
        recovery_flags(&storage, &capture.meeting_id),
        (false.into(), false.into())
    );
    assert_eq!(receipts(&capture.base), [1, 2]);
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    assert_eq!(receipts(&capture.base), [1, 2]);
}

#[test]
fn an_existing_recording_is_retired_once_by_maintenance() {
    let (root, storage) = store();
    let capture = record(&storage, 3, 16000);
    register_without_retirement(&storage, &capture);
    assert_eq!(receipts(&capture.base), [1, 2, 3]);
    let storage = reopen(&root, storage);

    assert_eq!(
        storage.wav_receipt_meetings().unwrap(),
        vec![capture.meeting_id.clone()]
    );
    assert_eq!(retire(&storage, &capture.meeting_id), removed(3));
    assert!(receipts(&capture.base).is_empty());
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    storage
        .verify_canonical_audio(&capture.meeting_id, &NEVER)
        .unwrap();
    for name in [
        "recording.wav",
        "single-wav.json",
        "single-wav-owner.json",
        "manifest.json",
        "canonical-wav.json",
    ] {
        assert!(capture.base.join(name).is_file(), "{name}");
    }
}

#[test]
fn interrupted_retirement_resumes_after_restart() {
    let (root, mut storage) = store();
    let capture = record(&storage, 5, 16000);
    register_without_retirement(&storage, &capture);

    // 照合中の停止は何も削除せず、削除中の停止は古い連番から消した状態で終わる。
    let checks = Cell::new(0);
    assert_eq!(
        storage
            .retire_idle_wav_receipts(&capture.meeting_id, &|| {
                checks.set(checks.get() + 1);
                checks.get() > 3
            })
            .unwrap(),
        DEFERRED
    );
    assert_eq!(receipts(&capture.base), [1, 2, 3, 4, 5]);
    for expected in [vec![3, 4, 5], vec![5]] {
        let present = receipts(&capture.base).len();
        let result = storage
            .retire_idle_wav_receipts(&capture.meeting_id, &|| {
                receipts(&capture.base).len() + 2 <= present
            })
            .unwrap();
        assert_eq!(
            result,
            ReceiptRetirement {
                removed: 2,
                deferred: true
            }
        );
        assert_eq!(receipts(&capture.base), expected);
        storage = reopen(&root, storage);
        storage
            .verify_canonical_audio(&capture.meeting_id, &NEVER)
            .unwrap();
    }
    assert_eq!(retire(&storage, &capture.meeting_id), removed(1));
    assert!(receipts(&capture.base).is_empty());
}

#[test]
fn a_busy_or_reserved_meeting_is_left_for_later() {
    let (_root, storage) = store();
    let capture = record(&storage, 2, 16000);
    register_without_retirement(&storage, &capture);

    for kind in ["recording", "job", "export", "import", "audio_cleanup"] {
        let _work = storage
            .begin_meeting_work(&capture.meeting_id, kind, None)
            .unwrap();
        assert_eq!(retire(&storage, &capture.meeting_id), DEFERRED, "{kind}");
    }
    storage
        .reserve_meeting_deletion(&capture.meeting_id)
        .unwrap();
    assert_eq!(retire(&storage, &capture.meeting_id), DEFERRED);
    assert_eq!(receipts(&capture.base), [1, 2]);
    storage
        .release_meeting_deletion(&capture.meeting_id)
        .unwrap();

    // 再生は確定記録を使わないので、会議を開いたままでも整理できる。
    let _playback = storage
        .begin_meeting_work(&capture.meeting_id, "playback", None)
        .unwrap();
    let stopped = Cell::new(false);
    assert_eq!(
        storage
            .retire_idle_wav_receipts(&capture.meeting_id, &|| {
                // 整理中はこの会議の削除を開始できない。
                if !stopped.replace(true) {
                    assert!(storage
                        .reserve_meeting_deletion(&capture.meeting_id)
                        .is_err());
                }
                false
            })
            .unwrap(),
        removed(2)
    );
}

#[test]
fn only_receipts_proven_by_the_saved_tip_are_removed() {
    let (_root, storage) = store();
    let capture = record(&storage, 4, 16000);
    register_without_retirement(&storage, &capture);
    let original = std::fs::read(capture.base.join("wav-00000002.json")).unwrap();
    // 確定位置の先の記録と、形の似た別の名前は対象にしない。
    for name in ["wav-00000005.json", "wav-1.json", "wav-00000001.json.bak"] {
        std::fs::copy(
            capture.base.join("wav-00000001.json"),
            capture.base.join(name),
        )
        .unwrap();
    }

    let mut foreign: serde_json::Value = serde_json::from_slice(&original).unwrap();
    foreign["ownerId"] = Uuid::new_v4().to_string().into();
    let mut changed: serde_json::Value = serde_json::from_slice(&original).unwrap();
    changed["coverageFrames"] = serde_json::json!([1, 1]);
    for invalid in [
        serde_json::to_vec(&foreign).unwrap(),
        serde_json::to_vec(&changed).unwrap(),
        b"not a receipt".to_vec(),
    ] {
        std::fs::write(capture.base.join("wav-00000002.json"), invalid).unwrap();
        assert!(storage
            .retire_idle_wav_receipts(&capture.meeting_id, &NEVER)
            .is_err());
        assert_eq!(receipts(&capture.base), [1, 2, 3, 4, 5]);
    }

    // 途中が欠けている場合は、確定位置から連鎖で確認できる範囲だけを消す。
    std::fs::remove_file(capture.base.join("wav-00000002.json")).unwrap();
    assert_eq!(retire(&storage, &capture.meeting_id), removed(2));
    assert_eq!(receipts(&capture.base), [1, 5]);
    assert!(capture.base.join("wav-1.json").is_file());
    assert!(capture.base.join("wav-00000001.json.bak").is_file());
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn generations_keep_the_receipts_of_audio_left_unmerged() {
    let (_root, storage) = store();
    // 2 世代目は 1 世代目と重なり、3 世代目は後ろに続く。
    let capture = record_generations(&storage, &[0, 1_000_000, 10_000_000]);

    assert_eq!(save(&storage, &capture), vec![capture.session_id.clone()]);

    let merged = canonical_directory(&storage, &capture.meeting_id);
    assert!(merged
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("capture-assembled-"));
    assert!(receipts(&merged).is_empty());
    for (number, retired) in [(1, true), (2, false), (3, true)] {
        let directory = capture.generation(number);
        assert_eq!(directory.join("recording.wav").exists(), !retired);
        let expected: &[u32] = if retired { &[] } else { &[1, 2] };
        assert_eq!(receipts(&directory), expected, "generation {number}");
        assert!(directory.join("single-wav.json").is_file());
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn a_single_generation_recording_is_retired_in_place() {
    let (_root, storage) = store();
    let capture = record_generations(&storage, &[0]);
    save(&storage, &capture);
    let directory = capture.generation(1);
    assert_eq!(
        canonical_directory(&storage, &capture.meeting_id),
        directory
    );
    assert!(receipts(&directory).is_empty());
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn interrupted_generation_cleanup_keeps_receipts_until_resumed() {
    let (root, storage) = store();
    let capture = record_generations(&storage, &[0, 10_000_000]);
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("CREATE TRIGGER fail_audio_cleanup BEFORE UPDATE OF phase ON meeting_audio_commits WHEN NEW.phase='cleaned' BEGIN SELECT RAISE(ABORT,'synthetic cleanup failure'); END;")
        .unwrap();

    assert!(save(&storage, &capture).is_empty());

    assert_eq!(
        phase(&storage, &capture.meeting_id).as_deref(),
        Some("committed")
    );
    let merged = canonical_directory(&storage, &capture.meeting_id);
    let kept = receipts(&merged);
    assert!(!kept.is_empty());
    assert!(storage.wav_receipt_meetings().unwrap().is_empty());
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    for number in [1, 2] {
        assert_eq!(receipts(&capture.generation(number)), [1, 2]);
    }
    assert_eq!(receipts(&merged), kept);

    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_audio_cleanup")
        .unwrap();
    let storage = reopen(&root, storage);
    assert_eq!(
        storage.recover_completed_recordings().unwrap(),
        vec![capture.session_id.clone()]
    );
    assert!(receipts(&merged).is_empty());
    for number in [1, 2] {
        assert!(receipts(&capture.generation(number)).is_empty());
    }
}

#[test]
fn restored_and_undiagnosed_commits_are_left_untouched() {
    let (_root, storage) = store();
    let capture = record(&storage, 2, 16000);
    register_without_retirement(&storage, &capture);
    let source: String = storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_json FROM meeting_audio_commits WHERE meeting_id=?1",
            [&capture.meeting_id],
            |row| row.get(0),
        )
        .unwrap();
    let source: serde_json::Value = serde_json::from_str(&source).unwrap();
    let mut missing_diagnostics = source.clone();
    missing_diagnostics["wavRecovery"]
        .as_object_mut()
        .unwrap()
        .remove("diagnosticsKnown");
    let mut missing_partial = source.clone();
    missing_partial["wavRecovery"]
        .as_object_mut()
        .unwrap()
        .remove("partial");
    let mut missing_tip = source.clone();
    missing_tip.as_object_mut().unwrap().remove("singleWav");
    for old in [
        serde_json::json!({}),
        missing_diagnostics,
        missing_partial,
        missing_tip,
    ] {
        storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE meeting_audio_commits SET source_json=?2 WHERE meeting_id=?1",
                params![capture.meeting_id, old.to_string()],
            )
            .unwrap();
        assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
        assert_eq!(receipts(&capture.base), [1, 2]);
    }
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE meeting_audio_commits SET source_json=?2 WHERE meeting_id=?1",
            params![capture.meeting_id, source.to_string()],
        )
        .unwrap();
    // 追加復元した会議は、条件の値がそろっていても対象にしない。
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "INSERT INTO restore_provenance(id,meeting_id,domain,entity_key,source_archive,source_scope,source_key,restore_batch,restored_at) VALUES(?1,?1,'meetings',?1,'archive','','key','batch',0)",
            [&capture.meeting_id],
        )
        .unwrap();
    }
    assert!(storage.wav_receipt_meetings().unwrap().is_empty());
    assert_eq!(retire(&storage, &capture.meeting_id), removed(0));
    assert_eq!(receipts(&capture.base), [1, 2]);
    storage
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM restore_provenance", [])
        .unwrap();
    assert_eq!(retire(&storage, &capture.meeting_id), removed(2));
}

#[test]
fn an_unreadable_or_oversized_record_is_treated_as_empty() {
    let (_root, storage) = store();
    let meetings = BTreeSet::from([Uuid::new_v4().to_string()]);
    storage
        .record_retired_wav_receipt_meetings(meetings.clone())
        .unwrap();
    assert_eq!(storage.retired_wav_receipt_meetings().unwrap(), meetings);
    let replace = |json: &str, hash: &str| {
        storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE app_settings SET value_json=?1,content_hash=?2 WHERE key='wav_receipt_maintenance'",
                params![json, hash],
            )
            .unwrap();
        assert!(
            storage.retired_wav_receipt_meetings().unwrap().is_empty(),
            "{:.80}",
            json
        );
    };
    let valid = r#"{"schemaVersion":1,"meetings":["a"]}"#;
    replace(valid, &"0".repeat(64));
    for json in [
        "{}",
        r#"{"schemaVersion":2,"meetings":["a"]}"#,
        r#"{"schemaVersion":1,"meetings":["a"],"more":1}"#,
        &format!(
            r#"{{"schemaVersion":1,"meetings":["{}"]}}"#,
            "a".repeat(1_048_576)
        ),
    ] {
        replace(json, &mon_core::hash::sha256_hex(json.as_bytes()));
    }
}

/// 停止の処理（照合・登録・整理）でフォルダーを開き直す回数は、確定記録の数によらない。
#[test]
fn saving_opens_folders_a_fixed_number_of_times() {
    let folders = |blocks| {
        let (_root, storage) = store();
        let capture = record_stopped_generation(&storage, blocks, 16);
        let verified = folder_checks();
        #[cfg(windows)]
        let opened = mon_native::windows_files::directory_opens();
        assert_eq!(save(&storage, &capture), vec![capture.session_id.clone()]);
        assert!(receipts(&capture.generation(1)).is_empty());
        #[cfg(windows)]
        let opened = mon_native::windows_files::directory_opens() - opened;
        #[cfg(not(windows))]
        let opened = 0;
        (folder_checks() - verified, opened)
    };
    assert_eq!(folders(3), folders(12));
}

/// 確定記録1件につき所有者とアクセス権を調べるのは、照合と整理で開く2回だけ。
#[cfg(windows)]
#[test]
fn saving_inspects_permissions_once_per_opened_receipt() {
    let inspected = |blocks| {
        let (_root, storage) = store();
        let capture = record_stopped_generation(&storage, blocks, 16);
        let before = mon_native::windows_files::access_checks();
        save(&storage, &capture);
        mon_native::windows_files::access_checks() - before
    };
    assert_eq!(inspected(12) - inspected(3), 2 * 9);
}
