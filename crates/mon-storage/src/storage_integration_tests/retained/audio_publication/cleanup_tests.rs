use super::*;

fn workspace(storage: &Storage, meeting: &str) -> PathBuf {
    let session: String = storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT id FROM recording_sessions WHERE meeting_id=?1",
            [meeting],
            |r| r.get(0),
        )
        .unwrap();
    let path = storage
        .root
        .join("meetings")
        .join(meeting)
        .join("audio")
        .join(session);
    crate::native_fs::private_directories(&path, true).unwrap();
    path
}

fn wav(storage: &Storage, meeting: &str) -> PathBuf {
    let plan = storage.verify_canonical_audio(meeting, &|| false).unwrap();
    storage.meeting_mix_path(meeting, &plan.tracks[0]).unwrap()
}

#[test]
fn completed_workspace_retires_unknown_audio_and_parts_but_preserves_documents_and_caches() {
    let (_temp, storage, meeting, originals) = tests::fixture();
    let area = workspace(&storage, &meeting);
    for name in [
        "raw-microphone-00000001.caf",
        ".orphan.part",
        "unfinished.bin",
    ] {
        std::fs::write(area.join(name), b"unfinished audio").unwrap();
    }
    std::fs::write(area.join("empty.part"), b"").unwrap();
    for name in [
        "raw-microphone-00000001.json",
        ".final-flac.lock",
        "notes.pdf",
        ".mon-import-manifest-crashed.part",
    ] {
        std::fs::write(area.join(name), b"retained metadata").unwrap();
    }
    let registered_doc = area.join("attachment.caf");
    std::fs::write(&registered_doc, b"document with an audio suffix").unwrap();
    storage
        .register_ready_meeting_asset(
            &meeting,
            &mon_native::test_support::slash(registered_doc.strip_prefix(&storage.root).unwrap()),
            "application/octet-stream",
        )
        .unwrap();
    let cache = area.join("input.wav");
    std::fs::write(&cache, b"independently managed analysis cache").unwrap();
    storage
        .register_ready_meeting_asset(
            &meeting,
            &mon_native::test_support::slash(cache.strip_prefix(&storage.root).unwrap()),
            "audio/wav",
        )
        .unwrap();
    let outside = storage
        .root
        .join("meetings")
        .join(&meeting)
        .join("user-audio.wav");
    std::fs::write(&outside, b"outside producer workspace").unwrap();
    storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .unwrap();
    for name in [
        "raw-microphone-00000001.caf",
        ".orphan.part",
        "unfinished.bin",
        "empty.part",
    ] {
        assert!(!area.join(name).exists(), "{name}");
    }
    for name in [
        "raw-microphone-00000001.json",
        ".final-flac.lock",
        "notes.pdf",
        ".mon-import-manifest-crashed.part",
        "attachment.caf",
        "input.wav",
    ] {
        assert!(area.join(name).exists(), "{name}");
    }
    assert!(outside.exists());
    assert!(originals.iter().all(|p| !p.exists()));
    assert!(wav(&storage, &meeting).is_file());
}

#[test]
fn completed_import_removes_managed_copy_and_decoded_caf_but_never_external_original() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().join("managed")).unwrap();
    let external = temp.path().join("original.wav");
    let (import, area, _) = super::super::imports::tests::pending(&storage, "cleanup-import");
    let original = std::fs::read(area.join("original.wav")).unwrap();
    std::fs::write(&external, &original).unwrap();
    std::fs::write(area.join("empty.part"), b"").unwrap();
    storage.finalize_audio_import(&import.id).unwrap();
    assert!(!area.join("original.wav").exists());
    assert!(!area.join("decoded.caf").exists());
    assert!(!area.join("audio.flac").exists());
    assert!(!area.join("empty.part").exists());
    assert!(area.join("manifest.json").exists());
    assert_eq!(std::fs::read(external).unwrap(), original);
    assert!(wav(&storage, &import.meeting_id).is_file());
}

#[test]
fn active_work_defers_retirement_and_same_content_replacement_is_not_deleted() {
    let (_temp, storage, meeting, originals) = tests::fixture();
    let owner = storage.begin_meeting_work(&meeting, "job", None).unwrap();
    assert!(storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .is_err());
    assert!(originals.iter().all(|p| p.exists()));
    let canonical = wav(&storage, &meeting);
    drop(owner);
    let bytes = std::fs::read(&originals[0]).unwrap();
    std::fs::rename(&originals[0], originals[0].with_extension("held")).unwrap();
    std::fs::write(&originals[0], bytes).unwrap();
    assert!(storage
        .publish_single_wav(&meeting, &|| false, &|_, _| panic!("must reuse WAV"))
        .is_err());
    assert!(originals[0].exists());
    assert!(canonical.is_file());
}

#[test]
fn deletion_interruption_resumes_from_receipt_after_cold_open() {
    let (temp, storage, meeting, originals) = tests::fixture();
    assert!(storage
        .publish_single_wav(
            &meeting,
            &|| originals.iter().any(|p| !p.exists()),
            &|_, _| {}
        )
        .is_err());
    assert!(originals.iter().any(|p| !p.exists()));
    assert!(originals.iter().any(|p| p.exists()));
    let expected = std::fs::read(wav(&storage, &meeting)).unwrap();
    drop(storage);
    let storage = Storage::open(temp.path().to_path_buf()).unwrap();
    storage.finish_pending_meeting_audio().unwrap();
    assert!(originals.iter().all(|p| !p.exists()));
    assert_eq!(std::fs::read(wav(&storage, &meeting)).unwrap(), expected);
}

#[cfg(target_os = "macos")]
#[test]
fn cleanup_admits_saved_device_only_and_checks_the_current_device_before_removal() {
    use crate::storage::test_support::relocation_identity::with_change;

    for (scope, device_only, removed) in [
        ("audio-cleanup-saved", true, true),
        ("audio-cleanup-saved", false, false),
        ("audio-cleanup-live", true, false),
    ] {
        let (temp, storage, meeting, originals) = tests::fixture();
        let owner = storage.begin_meeting_work(&meeting, "job", None).unwrap();
        let cancel = crate::storage::test_support::never_cancelled;
        assert!(storage
            .publish_single_wav(&meeting, &cancel, &|_, _| {})
            .is_err());
        let receipt = |storage: &Storage| {
            storage
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cleanup_json FROM meeting_audio_commits WHERE meeting_id=?1",
                    [&meeting],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
        };
        let saved = receipt(&storage);
        drop(owner);
        drop(storage);

        let storage = Storage::open(temp.path().to_path_buf()).unwrap();
        let result = with_change(scope, device_only, || {
            storage.finish_pending_meeting_audio()
        });
        assert_eq!(result.is_ok(), removed, "{scope}: {result:?}");
        assert!(originals.iter().all(|p| p.exists() != removed));
        assert_eq!(receipt(&storage), saved);
    }
}

#[test]
fn failed_database_completion_retries_without_requiring_deleted_inputs() {
    let (_temp, storage, meeting, originals) = tests::fixture();
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_audio_cleanup BEFORE UPDATE OF phase ON meeting_audio_commits WHEN NEW.phase='cleaned' BEGIN SELECT RAISE(ABORT,'synthetic cleanup failure'); END;").unwrap();
    assert!(storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .is_err());
    assert!(originals.iter().all(|p| !p.exists()));
    let canonical = wav(&storage, &meeting);
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_audio_cleanup")
        .unwrap();
    storage
        .publish_single_wav(&meeting, &|| false, &|_, _| panic!("do not regenerate"))
        .unwrap();
    assert_eq!(wav(&storage, &meeting), canonical);
}

#[cfg(windows)]
#[test]
fn windows_busy_input_retains_receipt_until_handle_is_closed() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_temp, storage, meeting, originals) = tests::fixture();
    let owner = storage.begin_meeting_work(&meeting, "job", None).unwrap();
    assert!(storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .is_err());
    drop(owner);
    let busy = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&originals[0])
        .unwrap();
    assert!(storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .is_err());
    assert!(originals[0].exists());
    drop(busy);
    storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .unwrap();
    assert!(originals.iter().all(|p| !p.exists()));
    assert!(wav(&storage, &meeting).is_file());
}

#[test]
fn interrupted_recording_does_not_authorize_unknown_workspace_cleanup() {
    let (_temp, storage, meeting, _) = tests::fixture();
    let area = workspace(&storage, &meeting);
    let source = {
        let db = storage.connection.lock().unwrap();
        inputs::read(&db, &meeting).unwrap()
    };
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE recording_sessions SET state='interrupted' WHERE meeting_id=?1",
            [&meeting],
        )
        .unwrap();
    let tail = area.join("raw-microphone-00000099.caf");
    std::fs::write(&tail, b"unrescued tail").unwrap();
    let mut files = Vec::new();
    cleanup::inventory(
        &storage,
        &meeting,
        Some(&source),
        &area.join("keep.wav"),
        &mut files,
        &|| false,
    )
    .unwrap();
    assert!(!files.iter().any(|f| f.relative.ends_with("00000099.caf")));
    assert!(tail.exists());
}

#[cfg(any(unix, windows))]
#[test]
fn workspace_links_are_not_followed_or_removed() {
    let (_temp, storage, meeting, _) = tests::fixture();
    let area = workspace(&storage, &meeting);
    let external = tempfile::tempdir().unwrap();
    std::fs::write(external.path().join("keep.caf"), b"external").unwrap();
    mon_native::symlink_or_return!(external.path(), area.join("linked"));
    storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .unwrap();
    assert!(external.path().join("keep.caf").exists());
    assert!(area.join("linked").is_symlink());
}

#[test]
fn legacy_flac_input_directory_retires_unregistered_parts() {
    let (_temp, storage, meeting, originals) = tests::fixture();
    let (track, asset, frames, size, hash): (String, String, i64, i64, String) = storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT t.id,a.id,c.frame_count,a.size_bytes,a.content_hash FROM audio_tracks t JOIN audio_chunks c ON c.track_id=t.id JOIN file_assets a ON a.id=c.file_asset_id WHERE t.meeting_id=?1 AND t.kind='mic'",
            [&meeting],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    let relative = Path::new("meetings")
        .join(&meeting)
        .join("audio")
        .join(&track);
    let area = storage.root.join(&relative);
    crate::native_fs::private_directories(&area, true).unwrap();
    let path = area.join("legacy.flac");
    let mut source = crate::audio::VerifiedAudio::open(
        std::fs::File::open(&originals[0]).unwrap(),
        size as u64,
        &hash,
    )
    .unwrap();
    let saved =
        crate::audio::flac::write_segment(&mut source, 0, frames as u64, &path, &|| false, &|_| {})
            .unwrap();
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE audio_tracks SET format='flac' WHERE id=?1",
            [&track],
        )
        .unwrap();
        db.execute("UPDATE file_assets SET relative_path=?2,media_type='audio/flac',size_bytes=?3,content_hash=?4 WHERE id=?1", params![asset,relative.join("legacy.flac").to_string_lossy().replace('\\',"/"),saved.size as i64,saved.sha256]).unwrap();
    }
    let part = area.join(".unregistered-old.part");
    std::fs::write(&part, b"crashed encoder").unwrap();
    std::fs::write(area.join("retained.json"), b"metadata").unwrap();
    storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .unwrap();
    assert!(!path.exists());
    assert!(!part.exists());
    assert!(area.join("retained.json").exists());
    assert!(wav(&storage, &meeting).is_file());
}

#[test]
fn native_partial_plan_admits_track_with_only_unclaimed_crash_parts() {
    use crate::storage::publication_files::Directory;
    let (_temp, storage, meeting, _) = tests::fixture();
    let root = Directory::open(&workspace(&storage, &meeting)).unwrap();
    drop(root.create(".final-flac.lock").unwrap());
    let track = Uuid::new_v4().to_string();
    let chunk = Uuid::new_v4().to_string();
    let area = root.path.parent().unwrap().join(&track);
    crate::native_fs::private_directories(&area, true).unwrap();
    let output = Directory::open(&area).unwrap();
    let uncheckpointed_track = Uuid::new_v4().to_string();
    let uncheckpointed = root.path.parent().unwrap().join(&uncheckpointed_track);
    crate::native_fs::private_directories(&uncheckpointed, true).unwrap();
    let uncheckpointed_directory = Directory::open(&uncheckpointed).unwrap();
    let input_hash = "a".repeat(64);
    root.json(
        "partial-flac.json",
        &serde_json::json!({
            "schema_version":1,"input_hash":input_hash,
            "recording_directory":root.identity,
            "tracks":[
                {"id":track,"directory":output.identity,"chunks":[chunk]},
                {"id":uncheckpointed_track,"directory":uncheckpointed_directory.identity,"chunks":[Uuid::new_v4().to_string()]}
            ]
        }),
        None,
    )
    .unwrap();
    output
        .json(
            &format!(".{chunk}.json"),
            &serde_json::json!({
                "schema_version":1,"input_hash":input_hash,"chunk_id":chunk,
                "staging_name":format!(".{chunk}.{}.part", Uuid::new_v4()),
                "staging_identity":null,"audio":null
            }),
            None,
        )
        .unwrap();
    let part = area.join(".unclaimed-previous-attempt.part");
    std::fs::write(&part, b"created before an identity receipt was durable").unwrap();
    let no_checkpoint_part = uncheckpointed.join(".unclaimed.part");
    std::fs::write(&no_checkpoint_part, b"unregistered encoder leftover").unwrap();
    storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .unwrap();
    assert!(!part.exists());
    assert!(!no_checkpoint_part.exists());
    assert!(area.join(format!(".{chunk}.json")).exists());
    assert!(root.path.join("partial-flac.json").exists());
    assert!(root.path.join(".final-flac.lock").exists());
    assert!(wav(&storage, &meeting).is_file());
}

/// DB へ登録したが、元の音声を消す前に止まった状態。
fn committed_but_not_cleaned() -> (tempfile::TempDir, Storage, String, Vec<PathBuf>) {
    let (temp, storage, meeting, originals) = tests::fixture();
    let owner = storage.begin_meeting_work(&meeting, "job", None).unwrap();
    assert!(storage
        .publish_single_wav(&meeting, &|| false, &|_, _| {})
        .is_err());
    drop(owner);
    assert!(originals.iter().all(|p| p.exists()));
    (temp, storage, meeting, originals)
}
fn set_modified(path: &Path, time: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(time))
        .unwrap();
}
fn modified(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}
fn later(path: &Path) -> std::time::SystemTime {
    modified(path) + std::time::Duration::from_secs(10)
}
fn resume(storage: &Storage, meeting: &str) -> Result<(), String> {
    storage.publish_single_wav(meeting, &|| false, &|_, _| panic!("must reuse WAV"))
}
/// 正式音声の大きさと、再開で読んだ量。
fn resumed_reads(storage: &Storage, meeting: &str) -> (u64, u64) {
    let joined = std::fs::metadata(wav(storage, meeting)).unwrap().len();
    let _observations = crate::operation_observation::Scope::enter("recording_save", |_| {});
    resume(storage, meeting).unwrap();
    (joined, crate::operation_observation::measurements().0)
}
fn ledger(storage: &Storage) -> Vec<serde_json::Value> {
    let text: String = storage
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT cleanup_json FROM meeting_audio_commits", [], |r| {
            r.get(0)
        })
        .unwrap();
    serde_json::from_str(&text).unwrap()
}
/// 更新日時の項目がない、以前の版の台帳にする。
fn forget_modified(storage: &Storage) {
    let mut entries = ledger(storage);
    for entry in &mut entries {
        assert!(entry.as_object_mut().unwrap().remove("modified").is_some());
    }
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE meeting_audio_commits SET cleanup_json=?1",
            [serde_json::to_string(&entries).unwrap()],
        )
        .unwrap();
}

#[test]
fn unchanged_originals_are_removed_without_being_read_again() {
    let (_temp, storage, meeting, originals) = committed_but_not_cleaned();
    let (joined, read) = resumed_reads(&storage, &meeting);
    assert_eq!(read, joined);
    assert!(originals.iter().all(|p| !p.exists()));
}

#[test]
fn a_modification_time_change_alone_is_checked_by_content_and_cleaned() {
    let (_temp, storage, meeting, originals) = committed_but_not_cleaned();
    set_modified(&originals[0], later(&originals[0]));
    let changed = std::fs::metadata(&originals[0]).unwrap().len();
    let (joined, read) = resumed_reads(&storage, &meeting);
    assert_eq!(read, joined + changed);
    assert!(originals.iter().all(|p| !p.exists()));
}

#[test]
fn changed_content_or_size_keeps_the_originals() {
    for change in ["content", "size"] {
        let (_temp, storage, meeting, originals) = committed_but_not_cleaned();
        let time = modified(&originals[0]);
        let next = later(&originals[0]);
        let mut bytes = std::fs::read(&originals[0]).unwrap();
        if change == "content" {
            *bytes.last_mut().unwrap() ^= 0xff;
        } else {
            bytes.push(0);
        }
        std::fs::write(&originals[0], &bytes).unwrap();
        // サイズの違いは、更新日時が同じでも削除しない。
        set_modified(&originals[0], if change == "content" { next } else { time });
        assert_eq!(
            resume(&storage, &meeting).unwrap_err(),
            "整理予定の原音声が変更されています",
            "{change}"
        );
        assert_eq!(std::fs::read(&originals[0]).unwrap(), bytes, "{change}");
    }
}

#[test]
fn a_previous_ledger_without_modification_times_is_checked_by_content() {
    for changed in [false, true] {
        let (_temp, storage, meeting, originals) = committed_but_not_cleaned();
        forget_modified(&storage);
        if changed {
            let time = modified(&originals[0]);
            let mut bytes = std::fs::read(&originals[0]).unwrap();
            *bytes.last_mut().unwrap() ^= 0xff;
            std::fs::write(&originals[0], bytes).unwrap();
            set_modified(&originals[0], time);
            assert!(resume(&storage, &meeting).is_err());
            assert!(originals[0].exists());
        } else {
            let sources: u64 = originals
                .iter()
                .map(|p| std::fs::metadata(p).unwrap().len())
                .sum();
            let (joined, read) = resumed_reads(&storage, &meeting);
            assert_eq!(read, joined + sources);
            assert!(originals.iter().all(|p| !p.exists()));
        }
    }
}

/// 以前の版の台帳の形。新しい項目を読み飛ばせる。
#[test]
fn the_new_ledger_item_is_readable_by_the_previous_shape_and_optional() {
    #[derive(serde::Deserialize)]
    struct Previous {
        relative: String,
        bytes: u64,
        hash: String,
        identity: crate::storage::publication_files::Identity,
    }
    let (_temp, storage, _meeting, originals) = committed_but_not_cleaned();
    let entries = ledger(&storage);
    assert_eq!(entries.len(), originals.len());
    for entry in &entries {
        assert!(entry["modified"].is_array());
        assert!(entry["identity"].get("modified").is_none());
        let previous: Previous = serde_json::from_value(entry.clone()).unwrap();
        let mut old = entry.clone();
        old.as_object_mut().unwrap().remove("modified");
        let current: cleanup::RetiredAudio = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(current.modified, None);
        assert_eq!(current.relative, previous.relative);
        assert_eq!(current.bytes, previous.bytes);
        assert_eq!(current.hash, previous.hash);
        assert_eq!(current.identity, previous.identity);
        assert_eq!(serde_json::to_value(&current).unwrap(), old);
    }
}
