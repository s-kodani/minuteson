use super::*;
use crate::audio_import;
use mon_media::test_support::caf_fixture;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use std::cell::Cell;

#[test]
fn crashed_import_reconciles_its_operation_in_process_without_duplicate_meetings() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().to_owned()).unwrap();
    let (original, _, _) = pending(&storage, "crashed-import");
    let recovered = storage
        .reconcile_audio_import_operation("crashed-import", &|| false)
        .unwrap();
    assert_eq!(recovered.id, original.id);
    assert_eq!(recovered.meeting_id, original.meeting_id);
    assert_eq!(recovered.state, "ready");
    let again = storage
        .reconcile_audio_import_operation("crashed-import", &|| false)
        .unwrap();
    assert_eq!(again.id, recovered.id);
    let db = storage.connection.lock().unwrap();
    for table in ["meetings", "audio_imports"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}

#[test]
fn crashed_import_before_manifest_keeps_source_and_stops_without_guessing_success() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().to_owned()).unwrap();
    let (original, base, _) = pending(&storage, "incomplete-import");
    let source = std::fs::read(base.join("original.wav")).unwrap();
    std::fs::remove_file(base.join("manifest.json")).unwrap();
    assert!(storage
        .reconcile_audio_import_operation("incomplete-import", &|| false)
        .is_err());
    assert_eq!(storage.audio_import(&original.id).unwrap().state, "failed");
    assert_eq!(std::fs::read(base.join("original.wav")).unwrap(), source);
}

fn info() -> AudioInfo {
    AudioInfo {
        schema_version: 1,
        detected_format: "wav".into(),
        codec: "pcm".into(),
        sample_rate: 16000,
        channels: 2,
        frames: 64000,
        duration_us: 4_000_000,
    }
}
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
fn wav() -> Vec<u8> {
    wav_for(&info())
}
fn wav_for(info: &AudioInfo) -> Vec<u8> {
    let data: Vec<u8> = (0..info.frames)
        .flat_map(|_| [8192_i16, -16384_i16])
        .flat_map(|n| n.to_le_bytes())
        .collect();
    let mut h = Vec::new();
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16_u32.to_le_bytes());
    h.extend_from_slice(&1_u16.to_le_bytes());
    h.extend_from_slice(&2_u16.to_le_bytes());
    h.extend_from_slice(&info.sample_rate.to_le_bytes());
    h.extend_from_slice(&(info.sample_rate * 4).to_le_bytes());
    h.extend_from_slice(&4_u16.to_le_bytes());
    h.extend_from_slice(&16_u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&(data.len() as u32).to_le_bytes());
    h.extend_from_slice(&data);
    h
}
pub fn pending(s: &Storage, operation: &str) -> (ImportSnapshot, PathBuf, ImportManifest) {
    pending_configured(s, operation, &audio_import::ImportOptions::default())
}
pub(in crate::storage) fn pending_configured(
    s: &Storage,
    operation: &str,
    options: &audio_import::ImportOptions,
) -> (ImportSnapshot, PathBuf, ImportManifest) {
    pending_with_info(s, operation, options, info())
}
fn pending_with_info(
    s: &Storage,
    operation: &str,
    options: &audio_import::ImportOptions,
    info: AudioInfo,
) -> (ImportSnapshot, PathBuf, ImportManifest) {
    // Retain a v2 CAF workspace to exercise upgrade and interrupted-import recovery.
    let bytes = wav_for(&info);
    let source = Fingerprint {
        path: s.root.join("not-permanent.wav"),
        size: bytes.len() as u64,
        sha256: mon_core::hash::sha256_hex(&bytes),
    };
    let (import, created) = s
        .begin_audio_import_configured(
            "取り込み会議",
            operation,
            "会議.wav",
            &source,
            &info,
            options,
        )
        .unwrap();
    assert!(created);
    let base = s.audio_import_directory(&import).unwrap();
    std::fs::write(base.join("original.wav"), &bytes).unwrap();
    s.audio_import_converting(&import.id).unwrap();
    let caf = caf_fixture(
        info.sample_rate,
        2,
        3,
        32,
        4,
        &(0..info.frames)
            .flat_map(|_| [0.25_f32, -0.5_f32])
            .flat_map(|n| n.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    std::fs::write(base.join("decoded.caf"), &caf).unwrap();
    let manifest = ImportManifest {
        schema_version: 2,
        audio_format: Some("caf".into()),
        saved_audio: None,
        meeting_id: import.meeting_id.clone(),
        import_id: import.id.clone(),
        original_file_name: import.original_file_name.clone(),
        info,
        original: FileEvidence {
            size: source.size,
            sha256: source.sha256,
        },
        audio: FileEvidence {
            size: caf.len() as u64,
            sha256: mon_core::hash::sha256_hex(&caf),
        },
    };
    std::fs::write(
        base.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    (s.audio_import(&import.id).unwrap(), base, manifest)
}

pub fn pending_wav(s: &Storage, operation: &str) -> (ImportSnapshot, PathBuf, ImportManifest) {
    let (import, base, mut manifest) = pending(s, operation);
    let path = base.join("recording.wav");
    write_voice_wav(&path);
    let bytes = std::fs::read(&path).unwrap();
    manifest.schema_version = 4;
    manifest.audio_format = Some("wav".into());
    manifest.saved_audio = Some(audio_import::SavedAudio::for_source(&manifest.info).unwrap());
    manifest.audio = FileEvidence {
        size: bytes.len() as u64,
        sha256: mon_core::hash::sha256_hex(&bytes),
    };
    std::fs::write(
        base.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::remove_file(base.join("decoded.caf")).unwrap();
    (import, base, manifest)
}

fn write_voice_wav(path: &Path) {
    let mut writer = audio_import::VoiceWavWriter::new(path, 16000, 2).unwrap();
    for first in (0..64000).step_by(4096) {
        let pcm: Vec<_> = (first..(first + 4096).min(64000))
            .flat_map(|_| [0.25_f32, -0.5_f32])
            .collect();
        writer.push(&pcm).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn new_import_finalizer_leaves_legacy_audio_for_recovery() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().to_owned()).unwrap();
    let (import, base, _) = pending(&storage, "legacy-import-recovery");
    let manifest = std::fs::read(base.join("manifest.json")).unwrap();
    let caf = std::fs::read(base.join("decoded.caf")).unwrap();

    assert_eq!(
        storage
            .finalize_audio_import_cancellable(&import.id, &|| false)
            .unwrap_err(),
        "取り込みmanifestの音声形式・形式版が不正です"
    );
    assert_eq!(storage.audio_import(&import.id).unwrap(), import);
    assert_eq!(std::fs::read(base.join("manifest.json")).unwrap(), manifest);
    assert_eq!(std::fs::read(base.join("decoded.caf")).unwrap(), caf);
    assert!(!base.join("recording.wav").exists());

    let saved = storage
        .reconcile_audio_import_operation("legacy-import-recovery", &|| false)
        .unwrap();
    assert_eq!(saved.id, import.id);
    assert_eq!(saved.state, "ready");
    assert!(storage
        .verify_canonical_audio(&import.meeting_id, &|| false)
        .is_ok());
}

#[test]
fn canonical_import_adopts_the_decoded_wav_without_copying_pcm() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (import, base, manifest) = pending_wav(&s, "direct-wav");
    let path = base.join("recording.wav");
    let before = std::fs::read(&path).unwrap();
    assert_eq!(before.len(), 80 + 64000 * 2);
    let file = std::fs::File::open(&path).unwrap();
    let identity = publication_files::Identity::file(&file).unwrap();
    drop(file);

    assert_eq!(
        s.finalize_audio_import_cancellable(&import.id, &|| false)
            .unwrap()
            .state,
        "ready"
    );
    let plan = s
        .verify_canonical_audio(&import.meeting_id, &|| false)
        .unwrap();
    assert_eq!(plan.tracks.len(), 1);
    assert_eq!(count(&s, "audio_tracks", &import.meeting_id), 1);
    assert_eq!(count(&s, "audio_chunks", &import.meeting_id), 1);
    let final_path = s
        .meeting_mix_path(&import.meeting_id, &plan.tracks[0])
        .unwrap();
    identity
        .require(&std::fs::File::open(&final_path).unwrap())
        .unwrap();
    assert_eq!(std::fs::read(&final_path).unwrap(), before);
    assert_eq!(plan.tracks[0].chunks[0].hash, manifest.audio.sha256);
    assert_eq!(count(&s, "file_assets", &import.meeting_id), 3);
    assert!(!base.join("original.wav").exists());
    assert!(!base.join("decoded.caf").exists());
    assert!(!base.join("decoded-voice.caf").exists());
    assert_eq!(s.finalize_audio_import(&import.id).unwrap().state, "ready");
    identity
        .require(&std::fs::File::open(&final_path).unwrap())
        .unwrap();
}

#[test]
fn canonical_import_cancellation_from_final_progress_keeps_shared_pcm_for_retry() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (import, base, _) = pending_wav(&s, "direct-wav-progress-cancel");
    let path = base.join("recording.wav");
    let before = std::fs::read(&path).unwrap();
    let identity = publication_files::Identity::file(&std::fs::File::open(&path).unwrap()).unwrap();
    s.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_import_wav BEFORE INSERT ON meeting_audio_commits BEGIN SELECT RAISE(ABORT,'injected canonical commit failure'); END;").unwrap();
    assert!(s.finalize_audio_import(&import.id).is_err());
    assert_eq!(s.audio_import(&import.id).unwrap().state, "ready");
    assert_eq!(count(&s, "meeting_audio_commits", &import.meeting_id), 0);
    s.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_import_wav")
        .unwrap();

    let cancelled = Cell::new(false);
    let error = s
        .publish_single_wav(&import.meeting_id, &|| cancelled.get(), &|done, total| {
            if total > 0 && done == total {
                cancelled.set(true);
            }
        })
        .unwrap_err();
    assert!(cancelled.get());
    assert!(error.contains("中断"), "{error}");
    assert_eq!(count(&s, "meeting_audio_commits", &import.meeting_id), 0);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    identity
        .require(&std::fs::File::open(&path).unwrap())
        .unwrap();
    assert!(base.join("original.wav").exists());

    s.publish_single_wav(&import.meeting_id, &|| false, &|_, _| {})
        .unwrap();
    s.verify_canonical_audio(&import.meeting_id, &|| false)
        .unwrap();
    identity
        .require(&std::fs::File::open(&path).unwrap())
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(count(&s, "meeting_audio_commits", &import.meeting_id), 1);
}

#[test]
fn canonical_import_rejects_identical_pcm_replacement_from_final_progress() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (import, base, _) = pending_wav(&s, "direct-wav-progress-replacement");
    let path = base.join("recording.wav");
    let retained = base.join("retained-recording.wav");
    let bytes = std::fs::read(&path).unwrap();
    let identity = publication_files::Identity::file(&std::fs::File::open(&path).unwrap()).unwrap();
    s.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_import_wav BEFORE INSERT ON meeting_audio_commits BEGIN SELECT RAISE(ABORT,'injected canonical commit failure'); END;").unwrap();
    assert!(s.finalize_audio_import(&import.id).is_err());
    assert_eq!(s.audio_import(&import.id).unwrap().state, "ready");
    s.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_import_wav")
        .unwrap();

    let replaced = Cell::new(false);
    let error = s
        .publish_single_wav(&import.meeting_id, &|| false, &|done, total| {
            if total > 0 && done == total && !replaced.replace(true) {
                std::fs::rename(&path, &retained).unwrap();
                let mut options = std::fs::File::options();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut replacement = options.open(&path).unwrap();
                #[cfg(windows)]
                crate::windows_files::set_private(&path).unwrap();
                std::io::Write::write_all(&mut replacement, &bytes).unwrap();
                replacement.sync_all().unwrap();
            }
        })
        .unwrap_err();
    assert!(replaced.get());
    assert!(
        error.contains("変更") || error.contains("差し替え"),
        "{error}"
    );
    assert_eq!(s.audio_import(&import.id).unwrap().state, "ready");
    assert_eq!(count(&s, "meeting_audio_commits", &import.meeting_id), 0);
    assert!(s.canonical_audio_plan(&import.meeting_id).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read(&retained).unwrap(), bytes);
    identity
        .require(&std::fs::File::open(&retained).unwrap())
        .unwrap();
    assert_ne!(
        identity,
        publication_files::Identity::file(&std::fs::File::open(&path).unwrap()).unwrap()
    );
    assert!(base.join("original.wav").exists());
}

#[test]
fn legacy_compact_import_wraps_pcm_in_wav_without_requantizing() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (import, base, mut manifest) = pending(&s, "compact-caf-v3");
    let pcm: Vec<_> = (0..64000).flat_map(|i| (i as i16).to_le_bytes()).collect();
    let mut caf = mon_core::media::caf::voice_header(64000).unwrap().to_vec();
    caf.extend_from_slice(&pcm);
    std::fs::write(base.join("decoded-voice.caf"), &caf).unwrap();
    std::fs::remove_file(base.join("decoded.caf")).unwrap();
    manifest.schema_version = 3;
    manifest.saved_audio = Some(audio_import::SavedAudio::for_source(&manifest.info).unwrap());
    manifest.audio = FileEvidence {
        size: caf.len() as u64,
        sha256: mon_core::hash::sha256_hex(&caf),
    };
    std::fs::write(
        base.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    s.finalize_audio_import(&import.id).unwrap();
    let plan = s
        .verify_canonical_audio(&import.meeting_id, &|| false)
        .unwrap();
    let path = s
        .meeting_mix_path(&import.meeting_id, &plan.tracks[0])
        .unwrap();
    let wav = std::fs::read(&path).unwrap();
    assert_eq!(wav.len(), 80 + pcm.len());
    assert_eq!(&wav[80..], pcm);
    assert!(!base.join("decoded-voice.caf").exists());
}

#[test]
fn saving_observations_follow_boundaries_and_finish_short_output_frame_progress() {
    use std::{cell::RefCell, rc::Rc};
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (import, base, manifest) = pending_with_info(
        &s,
        "progress",
        &audio_import::ImportOptions::default(),
        AudioInfo {
            sample_rate: 48000,
            frames: 480,
            duration_us: 10_000,
            ..info()
        },
    );
    let notifications = Rc::new(RefCell::new(Vec::new()));
    let captured = notifications.clone();
    let observations = crate::operation_observation::Scope::enter("import", move |p| {
        captured.borrow_mut().push(p)
    });
    let saved = s.finalize_audio_import(&import.id).unwrap();
    assert_eq!(saved.state, "ready");
    // Check the final frame before Scope::drop can flush any pending count.
    let notifications = notifications.borrow();
    let mut stages: Vec<_> = notifications.iter().map(|p| p.stage.as_str()).collect();
    stages.dedup();
    assert_eq!(
        stages,
        [
            "import_checking_audio",
            "import_creating_wav",
            "import_verifying_audio",
            "import_committing_audio",
            "import_cleaning_intermediates",
        ]
    );
    for stage in stages {
        let first = notifications.iter().find(|p| p.stage == stage).unwrap();
        assert_eq!(first.completed, 0, "{stage} retained the previous count");
        assert_eq!(first.total, None);
    }
    let frames: Vec<_> = notifications
        .iter()
        .filter(|p| p.stage == "import_creating_wav" && p.total.is_some())
        .collect();
    assert_eq!(frames.first().unwrap().completed, 0);
    let last = frames.last().unwrap();
    assert_eq!(
        (last.completed, last.total, last.unit),
        (160, Some(160), "frames")
    );
    assert_ne!(last.total, Some(manifest.info.frames));
    let final_frame = notifications
        .iter()
        .position(|p| p.stage == "import_creating_wav" && p.completed == 160)
        .unwrap();
    assert!(notifications[final_frame + 1..]
        .iter()
        .any(|p| p.stage == "import_cleaning_intermediates"));
    drop(notifications);
    drop(observations);
    assert!(!base.join("original.wav").exists());
    assert!(!base.join("decoded.caf").exists());
    assert_eq!(
        s.verify_canonical_audio(&import.meeting_id, &|| false)
            .unwrap()
            .tracks[0]
            .chunks[0]
            .frames,
        160
    );
}
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
fn count(s: &Storage, table: &str, meeting: &str) -> i64 {
    s.connection
        .lock()
        .unwrap()
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE meeting_id=?1"),
            params![meeting],
            |r| r.get(0),
        )
        .unwrap()
}

// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
fn options() -> audio_import::ImportOptions {
    audio_import::ImportOptions { num_speakers: None }
}

#[cfg(test)]
/// An import through the product path, with a decoder that writes the canonical
/// WAV of `info()` as the platform decoder would.
fn import_decoded(
    s: &Storage,
    root: &Path,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(&str, u64),
    write: &dyn Fn(&Path),
) -> Result<ImportSnapshot, super::ImportError> {
    let original = root.join("source.wav");
    std::fs::write(&original, wav()).unwrap();
    let original = original.canonicalize().unwrap();
    let (proof, observed) = mon_native::file_verification::StableFile::capture(
        &original,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    super::import_configured(
        s,
        std::fs::File::open(&original).unwrap(),
        "会議.wav",
        &proof,
        &observed,
        &info(),
        "取り込み会議",
        "cancel",
        &audio_import::ImportOptions::default(),
        cancelled,
        progress,
        |_, output, _| {
            if let Some(output) = output {
                write(output);
            }
            Ok(info())
        },
    )
}

#[test]
fn a_cancellation_after_the_audio_is_saved_still_publishes_it() {
    use std::rc::Rc;
    for stage in [
        "import_creating_wav",
        "import_verifying_audio",
        "import_cleaning_intermediates",
    ] {
        let root = tempfile::tempdir().unwrap();
        let s = Storage::open(root.path().join("data")).unwrap();
        let stop = Rc::new(Cell::new(false));
        let requested = stop.clone();
        let observations = crate::operation_observation::Scope::enter("import", move |p| {
            if p.stage == stage {
                requested.set(true);
            }
        });
        let result = import_decoded(
            &s,
            root.path(),
            &|| stop.get(),
            &|_, _| {},
            &write_voice_wav,
        );
        drop(observations);
        assert!(stop.get(), "{stage}");
        let saved = result.unwrap_or_else(|error| panic!("{stage}: {error:?}"));
        assert_eq!(saved.state, "ready", "{stage}");
        assert_eq!(s.audio_import(&saved.id).unwrap(), saved, "{stage}");
        // Readable without waiting for the next start.
        assert_eq!(phase(&s, &saved.meeting_id), "cleaned", "{stage}");
        s.verify_canonical_audio(&saved.meeting_id, &|| false)
            .unwrap();
    }
}

#[cfg(test)]
fn phase(s: &Storage, meeting: &str) -> String {
    s.connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT phase FROM meeting_audio_commits WHERE meeting_id=?1",
            [meeting],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn a_failure_after_the_audio_is_saved_is_reported_and_finished_on_the_next_start() {
    let fail_publication = "CREATE TRIGGER reject_import_wav BEFORE INSERT ON meeting_audio_commits BEGIN SELECT RAISE(ABORT,'injected canonical commit failure'); END;";
    let unfinished = "取り込み音声の保存を完了できませんでした。元音声は保持しています: injected canonical commit failure";
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().join("data")).unwrap();
    let execute = |sql: &str| s.connection.lock().unwrap().execute_batch(sql).unwrap();
    execute(fail_publication);
    assert_eq!(
        import_decoded(&s, root.path(), &|| false, &|_, _| {}, &write_voice_wav),
        Err(super::ImportError::Failed(unfinished.into()))
    );
    let meeting = s.list_meetings().unwrap().remove(0).id;
    let id: String = s
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT id FROM audio_imports WHERE meeting_id=?1",
            [&meeting],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(s.audio_import(&id).unwrap().state, "ready");
    assert_eq!(
        s.reconcile_audio_import_operation("cancel", &|| false),
        Err(unfinished.into())
    );
    execute("DROP TRIGGER reject_import_wav;");
    s.finish_pending_import_audio().unwrap();
    s.verify_canonical_audio(&meeting, &|| false).unwrap();

    // The recovery of an interrupted import fails in the same place.
    let (pending, _, _) = pending_wav(&s, "recovered");
    s.audio_import_pending_finalization(&pending.id, "earlier failure")
        .unwrap();
    execute(fail_publication);
    assert_eq!(s.recover_audio_imports().unwrap(), vec![]);
    let saved = s.audio_import(&pending.id).unwrap();
    assert_eq!((saved.state.as_str(), saved.error_code), ("ready", None));
    execute("DROP TRIGGER reject_import_wav;");
    s.finish_pending_import_audio().unwrap();
    s.verify_canonical_audio(&pending.meeting_id, &|| false)
        .unwrap();
}

/// 復旧で全量をハッシュした回数。大きさで、元の写しと保存用の WAV を区別する。
#[cfg(test)]
fn assert_each_audio_hashed_once(manifest: &ImportManifest) {
    let sizes = mon_native::file_verification::take_hashed_sizes();
    for (name, size) in [
        ("original", manifest.original.size),
        ("wav", manifest.audio.size),
    ] {
        assert_eq!(
            sizes.iter().filter(|read| **read == size).count(),
            1,
            "{name}: {sizes:?}"
        );
    }
}

#[test]
fn recovering_an_interrupted_import_hashes_each_audio_once() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().join("data")).unwrap();
    let (import, _, manifest) = pending_wav(&s, "recover-once");
    mon_native::file_verification::take_hashed_sizes();
    assert_eq!(s.finalize_audio_import(&import.id).unwrap().state, "ready");
    assert_each_audio_hashed_once(&manifest);
    assert_eq!(phase(&s, &import.meeting_id), "cleaned");
}

#[test]
fn a_wav_changed_after_its_manifest_is_not_registered_by_recovery() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().join("data")).unwrap();
    let (import, base, _) = pending_wav(&s, "changed-wav");
    let path = base.join("recording.wav");
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 0xff;
    std::fs::write(&path, &bytes).unwrap();
    assert!(s.finalize_audio_import(&import.id).is_err());
    assert_eq!(s.audio_import(&import.id).unwrap(), import);
    assert_eq!(count(&s, "file_assets", &import.meeting_id), 0);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn publishing_a_ready_import_after_restart_hashes_each_audio_once() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().join("data")).unwrap();
    let execute = |sql: &str| s.connection.lock().unwrap().execute_batch(sql).unwrap();
    let (import, _, manifest) = pending_wav(&s, "publish-once");
    execute("CREATE TRIGGER reject_import_wav BEFORE INSERT ON meeting_audio_commits BEGIN SELECT RAISE(ABORT,'injected'); END;");
    assert!(s.finalize_audio_import(&import.id).is_err());
    assert_eq!(s.audio_import(&import.id).unwrap().state, "ready");
    execute("DROP TRIGGER reject_import_wav;");
    mon_native::file_verification::take_hashed_sizes();
    s.finish_pending_import_audio().unwrap();
    assert_each_audio_hashed_once(&manifest);
    assert_eq!(phase(&s, &import.meeting_id), "cleaned");
}

#[test]
fn a_cancellation_before_the_audio_is_saved_is_reported_as_cancelled() {
    for phase in ["copying", "decoding", "converting", "saving"] {
        let root = tempfile::tempdir().unwrap();
        let s = Storage::open(root.path().join("data")).unwrap();
        let stop = Cell::new(false);
        let result = import_decoded(
            &s,
            root.path(),
            &|| stop.get(),
            &|stage, _| {
                if stage == phase {
                    stop.set(true);
                }
            },
            &write_voice_wav,
        );
        assert_eq!(result, Err(super::ImportError::Cancelled), "{phase}");
        let meeting = s.list_meetings().unwrap().remove(0);
        assert_eq!(count(&s, "file_assets", &meeting.id), 0, "{phase}");
    }
}

#[test]
fn a_wav_that_differs_from_what_the_decoder_reported_is_not_saved() {
    for damage in ["cut off", "shorter than reported"] {
        let root = tempfile::tempdir().unwrap();
        let s = Storage::open(root.path().join("data")).unwrap();
        let result = import_decoded(&s, root.path(), &|| false, &|_, _| {}, &|path| {
            if damage == "cut off" {
                write_voice_wav(path);
                let file = std::fs::File::options().write(true).open(path).unwrap();
                file.set_len(file.metadata().unwrap().len() - 100).unwrap();
            } else {
                // A complete WAV of half the reported frames.
                let mut writer = audio_import::VoiceWavWriter::new(path, 16000, 2).unwrap();
                writer.push(&vec![0.25; 64000]).unwrap();
                writer.finish().unwrap();
            }
        });
        assert!(
            matches!(result, Err(super::ImportError::Failed(_))),
            "{damage}: {result:?}"
        );
        let meeting = s.list_meetings().unwrap().remove(0);
        assert_eq!(count(&s, "file_assets", &meeting.id), 0, "{damage}");
    }
}

#[test]
fn import_options_are_atomic_checked_and_idempotent() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let source = Fingerprint {
        path: root.path().join("source.wav"),
        size: 44,
        sha256: "a".repeat(64),
    };
    let chosen = options();
    s.connection.lock().unwrap().execute_batch("CREATE TRIGGER injected_options_failure BEFORE INSERT ON audio_import_options BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(s
        .begin_audio_import_configured("会議", "rollback", "source.wav", &source, &info(), &chosen)
        .is_err());
    assert!(s.list_meetings().unwrap().is_empty());
    let db = s.connection.lock().unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM audio_import_options", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM audio_import_commits", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    db.execute_batch("DROP TRIGGER injected_options_failure;")
        .unwrap();
    drop(db);
    let (first, new) = s
        .begin_audio_import_configured("会議", "op", "source.wav", &source, &info(), &chosen)
        .unwrap();
    assert!(new);
    let (same, new) = s
        .begin_audio_import_configured("会議", "op", "source.wav", &source, &info(), &chosen)
        .unwrap();
    assert!(!new);
    assert_eq!(first, same);
    assert_eq!(
        s.get_meeting(&first.meeting_id)
            .unwrap()
            .unwrap()
            .source_type,
        Some("audio_import".into())
    );
    let mut changed = chosen.clone();
    changed.num_speakers = Some(2);
    assert!(s
        .begin_audio_import_configured("会議", "op", "source.wav", &source, &info(), &changed)
        .is_err());
}

#[test]
fn import_finalization_and_recovery_cancel_keep_complete_evidence_for_retry() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (before, base, _) = pending(&s, "cancel-finalize");
    let calls = Cell::new(0);
    assert!(s
        .finalize_audio_import_cancellable(&before.id, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 5
        })
        .is_err());
    assert_eq!(s.audio_import(&before.id).unwrap().state, "converting");
    assert_eq!(count(&s, "file_assets", &before.meeting_id), 0);
    assert!(base.join("decoded.caf").is_file());
    assert!(base.join("manifest.json").is_file());
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    let interrupted = s.audio_import(&before.id).unwrap();
    assert!(s.recover_audio_imports_cancellable(&|| true).is_err());
    assert_eq!(s.audio_import(&before.id).unwrap(), interrupted);
    assert_eq!(s.recover_audio_imports().unwrap().len(), 1);
    assert_eq!(s.audio_import(&before.id).unwrap().state, "ready");
}

#[test]
fn invalid_import_options_are_rejected_before_audio_commit_or_automatic_handoff() {
    for valid_hash in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let s = Storage::open(root.path().into()).unwrap();
        let (import, base, _) = pending(&s, "bad-options");
        let json =
            "{\"profile\":\"unsupported\",\"meetingVocabulary\":[],\"expectedGlobalVersion\":null}";
        let digest = if valid_hash {
            mon_core::hash::sha256_hex(json.as_bytes())
        } else {
            "0".repeat(64)
        };
        let db = s.connection.lock().unwrap();
        db.execute_batch("DROP TRIGGER audio_import_options_fixed;")
            .unwrap();
        db.execute(
            "UPDATE audio_import_options SET options_json=?1,options_hash=?2 WHERE import_id=?3",
            params![json, digest, import.id],
        )
        .unwrap();
        drop(db);
        assert!(s.finalize_audio_import(&import.id).is_err());
        assert_eq!(count(&s, "file_assets", &import.meeting_id), 0);
        assert_eq!(count(&s, "analysis_flows", &import.meeting_id), 0);
        assert_eq!(
            s.get_meeting(&import.meeting_id)
                .unwrap()
                .unwrap()
                .lifecycle,
            "draft"
        );
        assert!(base.join("decoded.caf").is_file());
        assert!(base.join("original.wav").is_file());
    }
}

#[test]
fn import_commit_is_atomic_scoped_and_never_fabricates_capture_or_speakers() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (snapshot, base, _manifest) = pending(&s, "import");
    assert!(s.recorded_audio_plan(&snapshot.meeting_id).is_err());
    let saved = s.finalize_audio_import(&snapshot.id).unwrap();
    assert_eq!(saved.state, "ready");
    assert_eq!(
        s.get_meeting(&saved.meeting_id).unwrap().unwrap().lifecycle,
        "imported"
    );
    assert_eq!(count(&s, "file_assets", &saved.meeting_id), 3);
    assert_eq!(count(&s, "recording_sessions", &saved.meeting_id), 0);
    let plan = s.recorded_audio_plan(&saved.meeting_id).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    assert_eq!(plan.tracks[0].kind, "processed");
    assert_eq!(plan.tracks[0].channels, 1);
    assert_eq!(
        s.analysis_flow(&saved.meeting_id).unwrap().unwrap().stage,
        "pending"
    );
    let mut audio = s
        .prepare_track_audio(&saved.meeting_id, &plan.tracks[0].id, 0, 4_000_000)
        .unwrap();
    let pcm = audio.read_pcm(63999, 1).unwrap();
    assert!((f32::from_le_bytes(pcm[..4].try_into().unwrap()) + 0.125).abs() < 0.001);
    assert_eq!(s.finalize_audio_import(&snapshot.id).unwrap(), saved);
    assert_eq!(count(&s, "file_assets", &saved.meeting_id), 3);
    assert!(s.cleanup_audio_import(&snapshot.id).is_err());
    assert!(s.fail_audio_import(&snapshot.id, "failed", "bad").is_err());
    assert!(!base.join("original.wav").exists());
    assert!(!base.join("decoded.caf").exists());
    s.verify_canonical_audio(&saved.meeting_id, &|| false)
        .unwrap();
    assert!(s
        .load_current_analysis(&saved.meeting_id)
        .unwrap()
        .is_none());
    assert_eq!(s.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM speakers s JOIN analysis_revisions a ON a.id=s.analysis_revision_id WHERE a.meeting_id=?1",params![saved.meeting_id],|r|r.get::<_,i64>(0)).unwrap(),0);
}

#[test]
fn duplicate_import_operations_and_recording_exclusion_preserve_existing_work() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let source = Fingerprint {
        path: root.path().join("source.wav"),
        size: 44,
        sha256: "a".repeat(64),
    };
    let (first, new) = s
        .begin_audio_import("会議", "op", "source.wav", &source, &info())
        .unwrap();
    assert!(new);
    let (same, new) = s
        .begin_audio_import("会議", "op", "source.wav", &source, &info())
        .unwrap();
    assert!(!new);
    assert_eq!(first, same);
    assert!(s
        .begin_audio_import("別名", "op", "source.wav", &source, &info())
        .is_err());
    assert!(s
        .begin_audio_import("他の会議", "other", "source.wav", &source, &info())
        .is_err());
    assert_eq!(s.list_meetings().unwrap().len(), 1);
    let other = s.create_meeting("録音").unwrap();
    let config = RecordingConfig {
        mode: "system".into(),
        backend: "screencapturekit".into(),
        target_pids: vec![],
        microphone_device_uid: None,
        target_application_identity: None,
    };
    assert!(s.prepare_recording(&other.id, &config, "capture").is_err());
    s.fail_audio_import(&first.id, "cancelled", "取消").unwrap();
    s.prepare_recording(&other.id, &config, "capture").unwrap();
    assert!(s
        .begin_audio_import("会議", "new", "source.wav", &source, &info())
        .is_err());
    assert_eq!(s.list_meetings().unwrap().len(), 2);
}

#[test]
fn import_db_failure_rolls_back_assets_track_lifecycle_and_handoff_then_recovers() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (snapshot, base, _) = pending(&s, "recover");
    s.connection.lock().unwrap().execute_batch("CREATE TRIGGER injected_import_failure BEFORE INSERT ON analysis_flows BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(s.finalize_audio_import(&snapshot.id).is_err());
    assert_eq!(s.audio_import(&snapshot.id).unwrap().state, "converting");
    assert_eq!(
        s.get_meeting(&snapshot.meeting_id)
            .unwrap()
            .unwrap()
            .lifecycle,
        "draft"
    );
    assert_eq!(count(&s, "file_assets", &snapshot.meeting_id), 0);
    assert_eq!(count(&s, "audio_tracks", &snapshot.meeting_id), 0);
    assert_eq!(count(&s, "analysis_flows", &snapshot.meeting_id), 0);
    assert!(base.join("manifest.json").exists());
    s.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER injected_import_failure;")
        .unwrap();
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    assert_eq!(
        s.audio_import(&snapshot.id).unwrap().error_code.as_deref(),
        Some("interrupted")
    );
    assert_eq!(s.recover_audio_imports().unwrap().len(), 1);
    assert!(s.recover_audio_imports().unwrap().is_empty());
    assert_eq!(s.audio_import(&snapshot.id).unwrap().state, "ready");
    assert_eq!(count(&s, "audio_tracks", &snapshot.meeting_id), 1);
    assert_eq!(count(&s, "file_assets", &snapshot.meeting_id), 3);
}

#[test]
fn recovery_rejects_corrupt_complete_evidence_and_preserves_audio() {
    for name in ["manifest.json", "original.wav", "decoded.caf"] {
        let root = tempfile::tempdir().unwrap();
        let s = Storage::open(root.path().into()).unwrap();
        let (snapshot, base, _) = pending(&s, name);
        let file = base.join(name);
        let mut bytes = std::fs::read(&file).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&file, &bytes).unwrap();
        drop(s);
        let s = Storage::open(root.path().into()).unwrap();
        assert!(s.recover_audio_imports().unwrap().is_empty());
        assert_eq!(s.audio_import(&snapshot.id).unwrap().state, "failed");
        assert_eq!(count(&s, "file_assets", &snapshot.meeting_id), 0);
        assert_eq!(count(&s, "audio_tracks", &snapshot.meeting_id), 0);
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        assert!(base.join("original.wav").exists());
    }
}

#[test]
fn import_rejects_flac_relabelled_as_decoded_caf_with_matching_hash_and_geometry() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    let (snapshot, base, mut manifest) = pending(&storage, "wrong-container");
    let decoded = base.join("decoded.caf");
    let mut audio = VerifiedAudio::open(
        File::open(&decoded).unwrap(),
        manifest.audio.size,
        &manifest.audio.sha256,
    )
    .unwrap();
    let replacement = base.join("replacement.flac");
    let saved = crate::audio::flac::write_segment(
        &mut audio,
        0,
        manifest.info.frames,
        &replacement,
        &crate::storage::test_support::never_cancelled,
        &|_| {},
    )
    .unwrap();
    drop(audio);
    std::fs::remove_file(&decoded).unwrap();
    std::fs::rename(&replacement, &decoded).unwrap();
    manifest.audio = FileEvidence {
        size: saved.size,
        sha256: saved.sha256,
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    std::fs::write(base.join("manifest.json"), &manifest_bytes).unwrap();

    let error = storage.finalize_audio_import(&snapshot.id).unwrap_err();
    assert!(error.contains("CAF形式ではありません"), "{error}");
    assert_eq!(storage.audio_import(&snapshot.id).unwrap(), snapshot);
    assert_eq!(count(&storage, "file_assets", &snapshot.meeting_id), 0);
    assert_eq!(count(&storage, "audio_tracks", &snapshot.meeting_id), 0);
    assert_eq!(
        std::fs::read(base.join("manifest.json")).unwrap(),
        manifest_bytes
    );
    assert!(decoded.is_file());
}

#[test]
fn incomplete_import_cleanup_is_scoped_and_unknown_files_are_retained() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (_snapshot, base, _) = pending(&s, "incomplete");
    std::fs::remove_file(base.join("manifest.json")).unwrap();
    let unrelated = s.create_meeting("既存会議").unwrap();
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    assert!(s.recover_audio_imports().unwrap().is_empty());
    assert!(!base.exists());
    assert_eq!(s.get_meeting(&unrelated.id).unwrap().unwrap(), unrelated);
    let (snapshot, base, _) = pending(&s, "unknown");
    s.fail_audio_import(&snapshot.id, "failed", "error")
        .unwrap();
    for unknown in ["user-file", "audio.flac", ".mon-flac-fixture.part"] {
        let path = base.join(unknown);
        std::fs::write(&path, b"retain").unwrap();
        assert!(s.cleanup_audio_import(&snapshot.id).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"retain");
        assert!(base.join("original.wav").exists());
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn ready_import_metadata_and_track_roles_are_immutable_and_scoped() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (snapshot, _, _) = pending(&s, "immutable");
    s.finalize_audio_import(&snapshot.id).unwrap();
    let db = s.connection.lock().unwrap();
    assert!(db
        .execute(
            "UPDATE audio_import_commits SET source_hash=?2 WHERE import_id=?1",
            params![snapshot.id, "b".repeat(64)]
        )
        .is_err());
    assert!(db
        .execute(
            "UPDATE audio_imports SET original_file_name='different.wav' WHERE id=?1",
            params![snapshot.id]
        )
        .is_err());
    assert!(db.execute("INSERT INTO audio_tracks(id,meeting_id,import_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('false-mic',?1,?2,'mic','flac',16000,2,'ready',0,0)",params![snapshot.meeting_id,snapshot.id]).is_err());
    assert!(db
        .execute(
            "UPDATE audio_tracks SET kind='mic' WHERE import_id=?1",
            params![snapshot.id]
        )
        .is_err());
    let row: String = db
        .query_row(
            "SELECT info_json FROM audio_import_commits WHERE import_id=?1",
            params![snapshot.id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!row.contains("path"));
}

#[test]
fn import_symlink_paths_and_cleanup_links_never_touch_external_audio() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (snapshot, base, _) = pending(&s, "link");
    let external = outside.path().join("original.wav");
    std::fs::rename(base.join("original.wav"), &external).unwrap();
    mon_native::symlink_or_return!(&external, base.join("original.wav"));
    assert!(s.finalize_audio_import(&snapshot.id).is_err());
    s.fail_audio_import(&snapshot.id, "failed", "symlink")
        .unwrap();
    assert!(s.cleanup_audio_import(&snapshot.id).is_err());
    assert_eq!(std::fs::read(external).unwrap(), wav());
}

#[test]
fn import_info_bounds_and_space_estimate_are_checked_before_saved_audio() {
    let mut bad = info();
    bad.frames = 16000 * 14400 + 1;
    assert!(bad.validate().is_err());
    bad = info();
    bad.duration_us += 1;
    assert!(bad.validate().is_err());
    bad = info();
    bad.codec = "video".into();
    assert!(bad.validate().is_err());
    assert!(info().required_bytes(u64::MAX).is_err());
    assert_eq!(
        info().required_bytes(44).unwrap(),
        // One canonical mono PCM16 WAV, its 80-byte header, the original and
        // the existing reserve. No second intermediate audio copy is needed.
        64000 * 2 + 80 + 44 + 128 * 1024 * 1024
    );
}

#[test]
fn compact_import_upgrade_retains_old_pcm_until_commit_and_resumes_without_reencoding() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let source = AudioInfo {
        sample_rate: 44100,
        frames: 44107,
        duration_us: 44107 * 1_000_000 / 44100,
        ..info()
    };
    let (import, base, _) = pending_with_info(
        &s,
        "compact-upgrade",
        &audio_import::ImportOptions::default(),
        source.clone(),
    );
    let old = std::fs::read(base.join("decoded.caf")).unwrap();
    s.connection.lock().unwrap().execute_batch("CREATE TRIGGER compact_fail BEFORE INSERT ON file_assets BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(s.finalize_audio_import(&import.id).is_err());
    let manifest: ImportManifest =
        serde_json::from_slice(&std::fs::read(base.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest.schema_version, 4);
    assert_eq!(manifest.audio_format.as_deref(), Some("wav"));
    assert_eq!(manifest.info, source);
    let saved = manifest.saved_audio.unwrap();
    assert_eq!(
        (saved.sample_rate, saved.channels, saved.frames),
        (16000, 1, 16003)
    );
    let path = base.join("recording.wav");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 80 + 16003 * 2);
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(std::fs::read(base.join("decoded.caf")).unwrap(), old);
    assert_eq!(count(&s, "file_assets", &import.meeting_id), 0);
    assert!(s.finalize_audio_import(&import.id).is_err());
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );
    s.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER compact_fail;")
        .unwrap();
    s.finalize_audio_import(&import.id).unwrap();
    assert_eq!(s.audio_import(&import.id).unwrap().info, source);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );
    assert!(!base.join("decoded.caf").exists());
    assert!(s
        .verify_canonical_audio(&import.meeting_id, &|| false)
        .is_ok());
}

#[cfg(all(test, unix))]
fn fake_helper(root: &Path) -> Fingerprint {
    use std::os::unix::fs::PermissionsExt;
    let wav = root.join("fixture.wav");
    write_voice_wav(&wav);
    let helper = root.join("fake-import-helper");
    std::fs::write(
        &helper,
        format!(
            "#!/bin/sh\nif test \"$3\" != '-'; then cp '{}' \"$3\"; fi\nprintf '%s' '{}'\n",
            wav.display(),
            serde_json::to_string(&info()).unwrap()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    Fingerprint::capture(&helper, &crate::storage::test_support::never_cancelled).unwrap()
}
#[cfg(unix)]
#[test]
fn import_cancellation_cleans_only_uncommitted_copy_and_conversion() {
    for phase in ["copying", "converting"] {
        let root = tempfile::tempdir().unwrap();
        let s = Storage::open(root.path().join("data")).unwrap();
        let helper = fake_helper(root.path());
        let original = root.path().join("source.wav");
        std::fs::write(&original, wav()).unwrap();
        let selected = super::import_unix::inspect(
            &original,
            &helper,
            s.import_scratch().unwrap(),
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap_or_else(|error| panic!("{phase}: {error}"));
        let stop = Cell::new(false);
        assert!(super::import_unix::import(
            &s,
            selected,
            &helper,
            "取消",
            phase,
            &|| stop.get(),
            &|stage, _| if stage == phase {
                stop.set(true)
            }
        )
        .is_err());
        let meeting = s.list_meetings().unwrap().remove(0);
        assert_eq!(count(&s, "file_assets", &meeting.id), 0);
        assert_eq!(std::fs::read(&original).unwrap(), wav());
        let (state, code): (String, String) = s
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT state,error_code FROM audio_imports WHERE meeting_id=?1",
                params![meeting.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((state.as_str(), code.as_str()), ("failed", "cancelled"));
    }
}
#[cfg(unix)]
#[test]
fn inspected_source_changes_and_duplicate_starts_never_delete_an_active_import() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().join("data")).unwrap();
    let helper = fake_helper(root.path());
    let original = root.path().join("source.wav");
    std::fs::write(&original, wav()).unwrap();
    let selected = super::import_unix::inspect(
        &original,
        &helper,
        s.import_scratch().unwrap(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let (active, created) = s
        .begin_audio_import(
            "会議",
            "same",
            &selected.file_name,
            &selected.proof,
            &selected.info,
        )
        .unwrap();
    assert!(created);
    let directory = s.audio_import_directory(&active).unwrap();
    std::fs::write(directory.join("original.wav"), b"active copy").unwrap();
    assert!(super::import_unix::import(
        &s,
        selected,
        &helper,
        "会議",
        "same",
        &crate::storage::test_support::never_cancelled,
        &|_, _| {}
    )
    .is_err());
    assert_eq!(s.audio_import(&active.id).unwrap().state, "copying");
    assert_eq!(
        std::fs::read(directory.join("original.wav")).unwrap(),
        b"active copy"
    );
    s.fail_audio_import(&active.id, "cancelled", "cancelled")
        .unwrap();
    s.cleanup_audio_import(&active.id).unwrap();
    let selected = super::import_unix::inspect(
        &original,
        &helper,
        s.import_scratch().unwrap(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    std::fs::write(&original, b"changed").unwrap();
    assert!(super::import_unix::import(
        &s,
        selected,
        &helper,
        "変更",
        "changed",
        &crate::storage::test_support::never_cancelled,
        &|_, _| {}
    )
    .is_err());
    assert_eq!(std::fs::read(original).unwrap(), b"changed");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires MON_IMPORT_HELPER and MON_IMPORT_FFMPEG; real file decoding, no recording"]
fn native_import_all_formats_are_content_detected_and_survive_external_source_move() {
    use std::process::Command;
    let helper = Fingerprint::capture(
        Path::new(&std::env::var("MON_IMPORT_HELPER").unwrap()),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let ffmpeg = std::env::var("MON_IMPORT_FFMPEG").unwrap();
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("source.wav");
    std::fs::write(&input, wav()).unwrap();
    for (name, codec, format) in [
        ("wav", "pcm_s16le", "wav"),
        ("float-wav", "pcm_f32le", "wav"),
        ("mp3", "libmp3lame", "mp3"),
        ("aac", "aac", "ipod"),
        ("alac", "alac", "ipod"),
        ("flac", "flac", "flac"),
    ] {
        let source = root.path().join(format!("{name}.wrong-extension"));
        let result = Command::new(&ffmpeg)
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(&input)
            .args(["-c:a", codec, "-f", format])
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let s = Storage::open(root.path().join(format!("store-{name}"))).unwrap();
        let selected = super::import_unix::inspect(
            &source,
            &helper,
            s.import_scratch().unwrap(),
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            selected.info.detected_format,
            match name {
                "aac" | "alac" => "m4a",
                "float-wav" => "wav",
                _ => name,
            }
        );
        assert_eq!(selected.info.channels, 2);
        let original = std::fs::read(&source).unwrap();
        let proof = selected.proof.clone();
        let saved = super::import_unix::import(
            &s,
            selected,
            &helper,
            "実復号試験",
            name,
            &crate::storage::test_support::never_cancelled,
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(saved.state, "ready");
        assert_eq!(std::fs::read(&source).unwrap(), original);
        std::fs::rename(&source, root.path().join(format!("moved-{name}"))).unwrap();
        drop(s);
        let s = Storage::open(root.path().join(format!("store-{name}"))).unwrap();
        let plan = s
            .verify_canonical_audio(&saved.meeting_id, &|| false)
            .unwrap();
        assert_eq!(plan.tracks.len(), 1);
        assert_eq!(plan.tracks[0].kind, "processed");
        assert_eq!(plan.tracks[0].sample_rate, 16000);
        assert_eq!(plan.tracks[0].channels, 1);
        assert_eq!(count(&s, "recording_sessions", &saved.meeting_id), 0);
        let mut audio = s
            .prepare_track_audio(
                &saved.meeting_id,
                &plan.tracks[0].id,
                0,
                saved.info.duration_us,
            )
            .unwrap();
        assert_eq!(audio.channels, 1);
        assert!(!audio.read_pcm(0, 1).unwrap().is_empty());
        if matches!(name, "wav" | "float-wav" | "alac" | "flac") {
            let value = audio.read_pcm(63999, 1).unwrap();
            assert!((f32::from_le_bytes(value[..4].try_into().unwrap()) + 0.125).abs() < 0.001);
        }
        let original = s
            .audio_import_directory(&saved)
            .unwrap()
            .join(format!("original.{}", saved.info.detected_format));
        assert!(!original.exists());
        let directory = s.audio_import_directory(&saved).unwrap();
        assert!(!directory.join("decoded.caf").exists());
        assert!(!directory.join("audio.flac").exists());
        let source_hash: String = s
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT source_hash FROM audio_import_commits WHERE import_id=?1",
                [&saved.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(source_hash, proof.sha256);
    }
    let video = root.path().join("video.m4a");
    let result = Command::new(&ffmpeg)
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=16x16:rate=1:duration=1",
            "-i",
        ])
        .arg(&input)
        .args(["-t", "1", "-c:v", "mpeg4", "-c:a", "aac", "-f", "mp4"])
        .arg(&video)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let s = Storage::open(root.path().join("rejected")).unwrap();
    assert!(super::import_unix::inspect(
        &video,
        &helper,
        s.import_scratch().unwrap(),
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    std::fs::write(root.path().join("broken.wav"), b"not audio").unwrap();
    assert!(super::import_unix::inspect(
        &root.path().join("broken.wav"),
        &helper,
        s.import_scratch().unwrap(),
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert!(s.list_meetings().unwrap().is_empty());
}

#[test]
fn initial_import_rejects_out_of_range_speaker_counts_before_saving() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    for count in [0, 51, u32::MAX] {
        let configured = audio_import::ImportOptions {
            num_speakers: Some(count),
        };
        assert!(configured.validate_requested().is_err());
        let bytes = wav();
        let source = Fingerprint {
            path: s.root.join("not-permanent.wav"),
            size: bytes.len() as u64,
            sha256: mon_core::hash::sha256_hex(&bytes),
        };
        assert!(s
            .begin_audio_import_configured(
                "上限超過",
                "count-limit",
                "meeting.wav",
                &source,
                &info(),
                &configured,
            )
            .is_err());
    }
    // 以前の上限（100人）で保存された指定は、読み取りでは受け入れる。
    let stored = audio_import::ImportOptions {
        num_speakers: Some(70),
    };
    assert!(stored.validate().is_ok());
    assert!(stored.validate_requested().is_err());
    let configured = audio_import::ImportOptions {
        num_speakers: Some(5),
    };
    let (import, _, _) = pending_configured(&s, "count-replay", &configured);
    assert_eq!(
        super::read_options(&s.connection.lock().unwrap(), &import.id)
            .unwrap()
            .num_speakers,
        Some(5)
    );
}

#[test]
fn pcm_import_recovers_without_flac_and_roundtrips_canonical_wav_backup() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let s = Storage::open(root.join("source")).unwrap();
    let (snapshot, base, _) = pending(&s, "pcm-recovery");
    assert!(s
        .finalize_audio_import_cancellable(&snapshot.id, &|| true)
        .is_err());
    assert!(base.join("decoded.caf").is_file());
    assert!(!base.join("audio.flac").exists());
    drop(s);
    let s = Storage::open(root.join("source")).unwrap();
    let recovered = s.recover_audio_imports().unwrap();
    assert_eq!(
        recovered.len(),
        1,
        "{:?}",
        s.audio_import(&snapshot.id).unwrap()
    );
    let plan = s
        .verify_canonical_audio(&snapshot.meeting_id, &|| false)
        .unwrap();
    assert_eq!(plan.tracks[0].sample_rate, 16000);
    assert_eq!(plan.tracks[0].channels, 1);
    assert!(!base.join("decoded.caf").exists());
    assert!(!base.join("audio.flac").exists());
    let mut audio = s
        .prepare_track_audio(&snapshot.meeting_id, &plan.tracks[0].id, 0, 4_000_000)
        .unwrap();
    let value = audio.read_pcm(63999, 1).unwrap();
    assert!((f32::from_le_bytes(value[..4].try_into().unwrap()) + 0.125).abs() < 0.001);
    drop(audio);
    let archive = root.join("pcm.monbackup");
    s.create_backup_archive(&archive, &|| false).unwrap();
    let target = Storage::open(root.join("restored")).unwrap();
    let prepared = target
        .prepare_additive_restore(&archive, &|| false, &|_| {})
        .unwrap();
    let result = prepared.publish(
        &target,
        &prepared.preview().confirmation_id,
        &|| false,
        &|_| {},
    );
    // Restore APIs own collision and ID mapping; verify the published meeting.
    let result = result.unwrap();
    target
        .verify_canonical_audio(&result.meeting_ids[0], &|| false)
        .unwrap();
}

#[test]
fn pcm_import_rejects_ambiguous_or_changed_staging_before_commit() {
    for changed_bytes in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let s = Storage::open(temp.path().join("data")).unwrap();
        let (snapshot, base, mut manifest) = pending(&s, "bad-pcm");
        if changed_bytes {
            std::fs::write(base.join("decoded.caf"), b"broken").unwrap();
        } else {
            manifest.audio_format = Some("flac".into());
            std::fs::write(
                base.join("manifest.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
        }
        assert!(s.finalize_audio_import(&snapshot.id).is_err());
        assert_eq!(count(&s, "file_assets", &snapshot.meeting_id), 0);
        assert!(base.join("original.wav").is_file());
    }
}
