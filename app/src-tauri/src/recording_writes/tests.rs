use super::*;
use mon_core::capture::commit::RawPrefix;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use sha2::Digest;
use std::fs;
const OWNER: &str = "735027d4-a03e-43d3-830a-21e767dfaf88";
fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    // The reader accepts only a file whose DACL names no other user. A temporary
    // folder usually inherits such a DACL, but a development PC may add its own
    // group (for example a sandbox account) to the profile folder. Make the file
    // private as the Unix branch does, so the result no longer depends on the PC.
    #[cfg(windows)]
    mon_native::windows_files::set_private(path).unwrap();
}
fn fixture() -> (tempfile::TempDir, std::path::PathBuf, WriteReader) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().canonicalize().unwrap();
    let reader = WriteReader::pin(&path).unwrap();
    (root, path, reader)
}
fn append(path: &Path, prefix: RawPrefix, frames: u64) -> RawPrefix {
    let sequence = prefix.segments + 1;
    let mut audio = mon_core::media::caf::voice_header(frames).unwrap().to_vec();
    audio.extend((0..frames).flat_map(|n| ((n % 1000) as i16).to_le_bytes()));
    let start = prefix.last_end_nanoseconds.max(1_000_000_000);
    let duration = frames * 1_000_000_000 / 16000;
    let receipt = serde_json::to_vec(&serde_json::json!({"schemaVersion":3,
        "sampleEncoding":"pcm16","ownerId":OWNER,"lane":"microphone","sequence":sequence,
        "audioName":format!("raw-microphone-{sequence:08}.caf"),"sourceFrameStart":prefix.frames,
        "frames":frames,"sampleRate":16000,"channels":1,"captureOriginNanoseconds":start,
        "clockSegments":[{"sourceFrameStart":0,"sourceFrameEnd":frames,"timelineStartUs":0,
            "timelineEndUs":duration / 1000,"mappingJson":"{\"schema_version\":1,\"method\":\"linear\"}"}],
        "clockNanoseconds":[{"startNanoseconds":start,"endNanoseconds":start+duration}],
        "audioBytes":audio.len(),"audioSHA256":mon_core::hash::sha256_hex(&audio),
        "previousEntrySHA256":prefix.hash()})).unwrap();
    let next = prefix.prepare(&receipt).unwrap().next;
    write(
        &path.join(format!("raw-microphone-{sequence:08}.caf")),
        &audio,
    );
    write(
        &path.join(format!("raw-microphone-{sequence:08}.json")),
        &receipt,
    );
    write(
        &path.join("raw-microphone.json"),
        &next.tip(OWNER, "microphone", false).unwrap(),
    );
    next
}
#[test]
fn missing_and_empty_prefix_wait_without_claiming_saved_silence() {
    let (_root, path, mut reader) = fixture();
    let first = reader.read(&path, OWNER).unwrap();
    assert_eq!(first.microphone.state, "waiting");
    assert_eq!(first.microphone.frames, None);
    write(
        &path.join("raw-microphone.json"),
        &RawPrefix::default()
            .tip(OWNER, "microphone", false)
            .unwrap(),
    );
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.state,
        "waiting"
    );
    // A leftover continuous file never substitutes for committed evidence.
    write(&path.join("microphone.caf"), b"unconfirmed audio");
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.state,
        "waiting"
    );
}
#[test]
fn committed_segments_grow_without_continuous_caf_and_touching_tip_cannot_refresh_age() {
    let (_root, path, mut reader) = fixture();
    let prefix = append(&path, RawPrefix::default(), 64000);
    let first = reader.read(&path, OWNER).unwrap();
    assert_eq!(first.microphone.frames, Some(64000));
    assert_eq!(first.microphone.state, "written");
    assert_eq!(first.system.state, "waiting");
    assert!(!path.join("microphone.caf").exists());
    reader.microphone.previous.as_mut().unwrap().1 = 10_000;
    write(
        &path.join("raw-microphone.json"),
        &prefix.tip(OWNER, "microphone", true).unwrap(),
    );
    let closed = reader.read(&path, OWNER).unwrap();
    assert!(closed.microphone.age_ms.unwrap() >= 10_000);
    assert_eq!(closed.microphone.frames, Some(64000));
    assert!(closed.revision > first.revision);
}
#[test]
fn only_new_segments_are_hashed_and_latest_evidence_is_rechecked() {
    let (_root, path, mut reader) = fixture();
    let first = append(&path, RawPrefix::default(), 64000);
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.frames,
        Some(64000)
    );
    let second = append(&path, first, 64000);
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.frames,
        Some(128000)
    );
    // Old source damage is deliberately left to full publication validation;
    // live polling is bounded to new segments and the previous last segment.
    write(
        &path.join("raw-microphone-00000001.caf"),
        b"old damaged audio",
    );
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.frames,
        Some(second.frames)
    );
    write(
        &path.join("raw-microphone-00000002.caf"),
        b"changed latest audio",
    );
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.state,
        "unavailable"
    );
}
#[test]
fn missing_or_corrupt_advertised_pcm_never_advances_live_evidence() {
    for corrupt in [false, true] {
        let (_root, path, mut reader) = fixture();
        append(&path, RawPrefix::default(), 64000);
        let name = path.join("raw-microphone-00000001.caf");
        let valid = fs::read(&name).unwrap();
        if corrupt {
            let mut bad = valid.clone();
            bad[68] ^= 1;
            write(&name, &bad);
        } else {
            fs::remove_file(&name).unwrap();
        }
        assert_eq!(
            reader.read(&path, OWNER).unwrap().microphone.state,
            "unavailable"
        );
        write(&name, &valid);
        assert_eq!(
            reader.read(&path, OWNER).unwrap().microphone.frames,
            Some(64000)
        );
    }
}
#[test]
fn rollback_owner_mismatch_and_same_counter_hash_changes_invalidate_the_reader() {
    for mode in ["rollback", "owner", "hash"] {
        let (_root, path, mut reader) = fixture();
        let prefix = append(&path, RawPrefix::default(), 64000);
        assert_eq!(
            reader.read(&path, OWNER).unwrap().microphone.state,
            "written"
        );
        let valid = prefix.tip(OWNER, "microphone", false).unwrap();
        let mut bad: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        match mode {
            "rollback" => {
                bad = serde_json::from_slice(
                    &RawPrefix::default()
                        .tip(OWNER, "microphone", false)
                        .unwrap(),
                )
                .unwrap()
            }
            "owner" => bad["ownerId"] = "735027d4-a03e-43d3-830a-21e767dfaf89".into(),
            _ => bad["lastEntrySHA256"] = "a".repeat(64).into(),
        }
        write(
            &path.join("raw-microphone.json"),
            &serde_json::to_vec(&bad).unwrap(),
        );
        assert_eq!(
            reader.read(&path, OWNER).unwrap().microphone.state,
            "unavailable"
        );
        write(&path.join("raw-microphone.json"), &valid);
        assert_eq!(
            reader.read(&path, OWNER).unwrap().microphone.state,
            "unavailable"
        );
    }
}
#[test]
fn owner_revision_and_serialized_nulls_remain_compatible() {
    let (_root, path, mut reader) = fixture();
    let value = serde_json::to_value(reader.read(&path, OWNER).unwrap()).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 5);
    assert!(value["microphone"]["frames"].is_null());
    assert!(value["microphone"]["ageMs"].is_null());
    assert!(reader
        .read(&path, "735027d4-a03e-43d3-830a-21e767dfaf89")
        .is_err());
    reader
        .revision
        .store(SAFE, std::sync::atomic::Ordering::Release);
    assert!(reader.read(&path, OWNER).is_err());
}
#[test]
fn linked_segment_and_replaced_pinned_directory_are_rejected() {
    // 退避先の親。固定した読み取りより先に宣言し、閉じた後に削除する。
    let held = tempfile::tempdir().unwrap();
    let (_root, path, mut reader) = fixture();
    append(&path, RawPrefix::default(), 64000);
    fs::hard_link(
        path.join("raw-microphone-00000001.caf"),
        path.join("shared.caf"),
    )
    .unwrap();
    assert_eq!(
        reader.read(&path, OWNER).unwrap().microphone.state,
        "unavailable"
    );
    if !mon_native::test_support::rename_substitution(&path, held.path().join("kept")) {
        return;
    }
    fs::create_dir(&path).unwrap();
    assert!(reader.read(&path, OWNER).is_err());
}

fn announce(feed: &crate::input_levels::LevelFeed, revision: u64, checkpoints: u32) {
    let line = serde_json::json!({"schemaVersion":2,"ownerId":OWNER,"revision":revision,
        "microphone":{"state":"waiting","windowFrames":null,"ageMs":null,"rms":null,"peak":null},
        "system":{"state":"waiting","windowFrames":null,"ageMs":null,"rms":null,"peak":null},
        "waveform":null,"checkpoints":checkpoints});
    feed.accept_line(&serde_json::to_vec(&line).unwrap());
}
fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(5), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn the_cache_ages_its_last_verification_and_shares_one_revision_sequence() {
    let (_root, path, mut reader) = fixture();
    let cache = reader.cache();
    // Before any verification nothing is claimed written, and asking opens no file.
    let first = cache.snapshot(OWNER).unwrap();
    assert_eq!(first.microphone.state, "waiting");
    assert_eq!(first.system.state, "waiting");
    // A single WAV's verified frames age from the checkpoint's own write time.
    let wrote = SystemTime::now() - Duration::from_secs(3);
    cache.store(Ok(Observed::Shared([(480, Some(wrote)), (0, None)])));
    let aged = cache.snapshot(OWNER).unwrap();
    assert_eq!(aged.microphone.state, "written");
    assert_eq!(aged.microphone.frames, Some(480));
    assert!(aged.microphone.age_ms.unwrap() >= 3000);
    assert_eq!(aged.system.state, "waiting");
    std::thread::sleep(Duration::from_millis(60));
    let later = cache.snapshot(OWNER).unwrap();
    assert!(later.microphone.age_ms.unwrap() >= aged.microphone.age_ms.unwrap() + 50);
    // A failed check is reported as it was, not as written audio.
    cache.store(Ok(Observed::Unavailable));
    assert_eq!(
        cache.snapshot(OWNER).unwrap().microphone.state,
        "unavailable"
    );
    cache.store(Err("書込み確認先の実体が変更されました".into()));
    assert!(cache.snapshot(OWNER).is_err());
    // The reader's own revisions and the cache's are one sequence that only grows.
    let direct = reader.read(&path, OWNER).unwrap();
    cache.store(Ok(Observed::PerLane));
    assert!(cache.snapshot(OWNER).unwrap().revision > direct.revision);
    assert!(reader.read(&path, OWNER).unwrap().revision > aged.revision);
}
#[test]
fn the_verifier_follows_announcements_and_ends_with_the_feed() {
    let (_root, path, reader) = fixture();
    let cache = reader.cache();
    let reader = Arc::new(Mutex::new(reader));
    let feed = crate::input_levels::LevelFeed::new(OWNER).unwrap();
    spawn_verifier(
        feed.clone(),
        reader.clone(),
        cache.clone(),
        path.clone(),
        OWNER.into(),
        Duration::from_millis(400),
    )
    .unwrap();
    wait_until("the verifier did not start", || cache.maintained());
    // Nothing is announced: it stays idle, and the cache is not filled.
    std::thread::sleep(Duration::from_millis(100));
    assert!(cache.observed.lock().unwrap().is_none());
    // The first announcement is verified at once (here: no WAV exists yet).
    announce(&feed, 1, 0);
    wait_until("the first announcement was not verified", || {
        cache.observed.lock().unwrap().is_some()
    });
    assert!(matches!(
        cache.observed.lock().unwrap().as_ref(),
        Some(Ok(Observed::PerLane))
    ));
    // With no news the safety net still looks again after its interval.
    *cache.observed.lock().unwrap() = None;
    wait_until("the safety net did not verify", || {
        cache.observed.lock().unwrap().is_some()
    });
    // A new announcement is verified without waiting for the safety net.
    *cache.observed.lock().unwrap() = None;
    let started = Instant::now();
    announce(&feed, 2, 1);
    wait_until("an announced checkpoint was not verified", || {
        cache.observed.lock().unwrap().is_some()
    });
    assert!(started.elapsed() < Duration::from_millis(300));
    // Closing the feed (helper exit, stop, owner change) ends the verifier even
    // while the reader is busy, and without waiting for the safety net.
    let busy = reader.lock().unwrap();
    let released = Instant::now();
    feed.close();
    drop(busy);
    wait_until("the verifier outlived its recording", || {
        !cache.maintained()
    });
    assert!(released.elapsed() < Duration::from_millis(300));
}
#[test]
fn a_mismatching_checkpoint_is_reported_unavailable_soon_after_it_is_announced() {
    let (_root, path, reader) = fixture();
    let cache = reader.cache();
    let reader = Arc::new(Mutex::new(reader));
    let feed = crate::input_levels::LevelFeed::new(OWNER).unwrap();
    spawn_verifier(
        feed.clone(),
        reader,
        cache.clone(),
        path.clone(),
        OWNER.into(),
        SAFETY_NET,
    )
    .unwrap();
    wait_until("the verifier did not start", || cache.maintained());
    // A published pointer that no checkpoint or audio backs up.
    write(&path.join("single-wav.json"), b"{\"schemaVersion\":1}");
    let started = Instant::now();
    announce(&feed, 1, 1);
    wait_until("the mismatch was not reported", || {
        cache
            .snapshot(OWNER)
            .is_ok_and(|s| s.microphone.state == "unavailable")
    });
    // Today's polling noticed within half a second; announcements are faster.
    assert!(started.elapsed() < Duration::from_millis(500));
    let snapshot = cache.snapshot(OWNER).unwrap();
    assert_eq!(snapshot.system.state, "unavailable");
    assert_eq!(snapshot.microphone.frames, None);
    feed.close();
}
