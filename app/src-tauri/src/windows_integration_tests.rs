//! Native Windows integration tests use owned temporary recordings only.
//! The helper's synthetic mode supplies deterministic PCM, never the microphone.
use crate::model_download_recipe::{RecipeExt, RecipeReviewExt};
use crate::{model_download_recipe::Recipe, model_placement::fs::Directory, Storage};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use uuid::Uuid;
fn helper() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../probes/windows-capture/build/Release/mon-windows-capture.exe")
        .canonicalize()
        .unwrap()
}

struct DriftFixture {
    storage: Storage,
    session: String,
    meeting: String,
    directory: PathBuf,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    _temp: tempfile::TempDir,
}
impl DriftFixture {
    fn new() -> Self {
        use std::os::windows::process::CommandExt;
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().join("data")).unwrap();
        let meeting = storage.create_meeting("Synthetic timestamp drift").unwrap();
        let session = storage
            .prepare_recording(
                &meeting.id,
                &crate::storage::RecordingConfig {
                    mode: "system".into(),
                    backend: "wasapi".into(),
                    target_pids: vec![],
                    microphone_device_uid: None,
                    target_application_identity: None,
                },
                &Uuid::new_v4().to_string(),
            )
            .unwrap();
        storage.mark_recording_started(&session.id).unwrap();
        let directory = storage
            .root()
            .join("meetings")
            .join(&meeting.id)
            .join("audio")
            .join(&session.id);
        fs::create_dir_all(&directory).unwrap();
        let output = Command::new(helper())
            .args(["--capture-format", "wav-v1"])
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .args([
                "--backend",
                "wasapi",
                "--mode",
                "system",
                "--input-level-owner",
                &session.id,
                "--parent-pid",
                &std::process::id().to_string(),
                "--synthetic",
                "--synthetic-clock-drift",
            ])
            .arg("--output")
            .arg(&directory)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self {
            _temp: temp,
            storage,
            session: session.id,
            meeting: meeting.id,
            directory,
        }
    }
}

#[test]
fn windows_clock_drift_uses_the_single_wav_proofs_and_finalizes_without_rewriting_pcm() {
    let f = DriftFixture::new();
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(f.directory.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(value["schemaVersion"], 5);
    assert_eq!(value["audioFormat"], "wav");
    assert_eq!(value["clockMappingSource"], "single_wav_v1");
    let mut cursor = crate::storage::recordings::wav::Cursor::default();
    let tip = cursor
        .read(&f.directory, &f.session, &|| false)
        .unwrap()
        .unwrap();
    assert!(tip.checkpoints >= 2);
    assert!(cursor.coverage.iter().all(|frames| *frames > 0));
    assert_eq!(value["singleWav"]["frames"], tip.frames);
    let original = fs::read(f.directory.join("recording.wav")).unwrap();
    f.storage.finalize_recording(&f.session).unwrap();
    assert_eq!(
        fs::read(f.directory.join("recording.wav")).unwrap(),
        original
    );
    let plan = f.storage.recorded_audio_plan(&f.meeting).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    assert_eq!(plan.tracks[0].kind, "processed");
    assert_eq!(plan.tracks[0].chunks[0].frames as u64, tip.frames);
    assert_eq!(
        plan.tracks[0].end_us,
        plan.tracks[0].chunks[0].frames * 1000000 / 16000
    );
    f.storage
        .verify_canonical_audio(&f.meeting, &|| false)
        .unwrap();
    for entry in fs::read_dir(&f.directory).unwrap() {
        assert!(!matches!(
            entry.unwrap().path().extension().and_then(|v| v.to_str()),
            Some("caf" | "flac")
        ));
    }
}

#[test]
fn windows_finalization_requires_exact_single_wav_ownership_and_verified_receipts() {
    for problem in [
        "missing_receipt",
        "reordered_receipts",
        "wrong_owner",
        "changed_pcm",
    ] {
        let f = DriftFixture::new();
        let manifest_path = f.directory.join("manifest.json");
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let first_path = f.directory.join("wav-00000001.json");
        let second_path = f.directory.join("wav-00000002.json");
        assert!(
            second_path.is_file(),
            "fixture must cross a durability checkpoint"
        );
        match problem {
            "missing_receipt" => fs::remove_file(&first_path).unwrap(),
            "reordered_receipts" => {
                let first = fs::read(&first_path).unwrap();
                let second = fs::read(&second_path).unwrap();
                fs::write(&first_path, second).unwrap();
                fs::write(&second_path, first).unwrap();
            }
            "wrong_owner" => {
                let path = f.directory.join("single-wav-owner.json");
                let mut owner: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                owner["inode"] = serde_json::json!(owner["inode"].as_u64().unwrap() ^ 1);
                fs::write(path, serde_json::to_vec(&owner).unwrap()).unwrap();
            }
            "changed_pcm" => {
                use std::io::{Seek, SeekFrom, Write};
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .open(f.directory.join("recording.wav"))
                    .unwrap();
                file.seek(SeekFrom::Start(80)).unwrap();
                file.write_all(&[0xff]).unwrap();
                file.sync_all().unwrap();
            }
            _ => unreachable!(),
        }
        let original_manifest = serde_json::to_vec(&manifest).unwrap();
        fs::write(&manifest_path, &original_manifest).unwrap();
        let original_audio = fs::read(f.directory.join("recording.wav")).unwrap();
        assert!(
            f.storage.finalize_recording(&f.session).is_err(),
            "{problem}"
        );
        assert_eq!(
            fs::read(&manifest_path).unwrap(),
            original_manifest,
            "{problem}"
        );
        assert_eq!(
            fs::read(f.directory.join("recording.wav")).unwrap(),
            original_audio,
            "{problem}"
        );
        assert!(
            f.storage.recorded_audio_plan(&f.meeting).is_err(),
            "{problem}"
        );
    }
}

#[test]
fn windows_finalization_preserves_verified_pcm_when_descriptive_metadata_is_damaged() {
    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(unused_imports)]
    use sha2::Digest;
    for problem in [
        "missing_marker",
        "unknown_marker",
        "wrong_tip_frames",
        "wrong_origin",
        "wrong_manifest_tip",
        "wrong_clock_domain",
        "wrong_capture_end",
    ] {
        let f = DriftFixture::new();
        let manifest_path = f.directory.join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let mut cursor = crate::storage::recordings::wav::Cursor::default();
        let proven = cursor
            .read(&f.directory, &f.session, &|| false)
            .unwrap()
            .unwrap();
        assert!(proven.checkpoints >= 2);
        match problem {
            "missing_marker" => {
                manifest
                    .as_object_mut()
                    .unwrap()
                    .remove("clockMappingSource");
            }
            "unknown_marker" => manifest["clockMappingSource"] = serde_json::json!("unknown"),
            "wrong_tip_frames" | "wrong_origin" => {
                let path = f.directory.join("single-wav.json");
                let mut tip: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                let field = if problem == "wrong_origin" {
                    "captureOriginNanoseconds"
                } else {
                    "frames"
                };
                tip[field] = serde_json::json!(tip[field].as_u64().unwrap() + 1);
                fs::write(path, serde_json::to_vec(&tip).unwrap()).unwrap();
            }
            "wrong_manifest_tip" => manifest["singleWav"]["frames"] = serde_json::json!(1),
            "wrong_clock_domain" => {
                manifest["captureClock"]["domain"] = serde_json::json!("unknown")
            }
            "wrong_capture_end" => {
                let end = manifest["captureEnd"]["endUs"].as_i64().unwrap() + 1000;
                for field in ["endUs", "microphoneClosedUs", "systemClosedUs"] {
                    manifest["captureEnd"][field] = serde_json::json!(end);
                }
            }
            _ => unreachable!(),
        }
        let original_manifest = serde_json::to_vec(&manifest).unwrap();
        fs::write(&manifest_path, &original_manifest).unwrap();
        let original_audio = fs::read(f.directory.join("recording.wav")).unwrap();
        let original_tip = fs::read(f.directory.join("single-wav.json")).unwrap();
        let saved = f
            .storage
            .finalize_recording(&f.session)
            .unwrap_or_else(|error| panic!("{problem}: {error}"));
        assert_eq!(
            saved.duration_us,
            proven.frames as i64 * 1_000_000 / 16000,
            "{problem}"
        );
        assert_eq!(
            fs::read(&manifest_path).unwrap(),
            original_manifest,
            "{problem}"
        );
        assert_eq!(
            fs::read(f.directory.join("recording.wav")).unwrap(),
            original_audio,
            "{problem}"
        );
        assert_eq!(
            fs::read(f.directory.join("single-wav.json")).unwrap(),
            original_tip,
            "{problem}"
        );
        let canonical: serde_json::Value =
            serde_json::from_slice(&fs::read(f.directory.join("canonical-wav.json")).unwrap())
                .unwrap();
        assert_eq!(
            canonical["clockMappingSource"], "single_wav_v1",
            "{problem}"
        );
        assert_eq!(canonical["singleWav"]["frames"], proven.frames, "{problem}");
        assert_eq!(
            canonical["singleWav"]["lastEntrySHA256"],
            serde_json::to_value(&proven).unwrap()["lastEntrySHA256"],
            "{problem}"
        );
        assert_eq!(
            canonical["wavPublication"]["sha256"],
            mon_core::hash::sha256_hex(&original_audio),
            "{problem}"
        );
        assert_eq!(canonical["wavRecovery"]["partial"], false, "{problem}");
        if !matches!(problem, "missing_marker" | "unknown_marker") {
            assert_eq!(saved.state, "interrupted", "{problem}");
            assert!(saved.ended_at_utc_ms.is_none(), "{problem}");
            assert_eq!(
                canonical["wavPublication"]["acquisitionEndKnown"], false,
                "{problem}"
            );
            assert!(canonical["captureEnd"].is_null(), "{problem}");
        }
        let plan = f.storage.recorded_audio_plan(&f.meeting).unwrap();
        assert_eq!(plan.tracks.len(), 1, "{problem}");
        assert_eq!(
            plan.tracks[0].chunks[0].frames as u64, proven.frames,
            "{problem}"
        );
        f.storage
            .verify_canonical_audio(&f.meeting, &|| false)
            .unwrap();
    }
}

#[test]
fn windows_resampled_packets_cross_wav_checkpoint_without_reversing_or_losing_pcm() {
    use std::os::windows::process::CommandExt;
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().canonicalize().unwrap();
    crate::windows_files::set_private(&directory).unwrap();
    let owner = Uuid::new_v4().to_string();
    let output = Command::new(helper())
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .args([
            "--capture-format",
            "wav-v1",
            "--backend",
            "wasapi",
            "--mode",
            "system",
            "--input-level-owner",
            &owner,
            "--parent-pid",
            &std::process::id().to_string(),
            "--synthetic",
            "--synthetic-clock-resampling",
        ])
        .arg("--output")
        .arg(&directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["state"], "saved");
    assert_eq!(manifest["schemaVersion"], 5);
    assert_eq!(manifest["timingEstimated"], true);
    // The fractional 48k -> 16k tail survives the converter and checkpoint.
    let saved_frames = (500_u64 * 479 * 16000).div_ceil(48000);
    let mut cursor = crate::storage::recordings::wav::Cursor::default();
    let tip = cursor.read(&directory, &owner, &|| false).unwrap().unwrap();
    assert!(tip.checkpoints >= 2);
    assert!(tip.frames >= saved_frames);
    for (index, lane) in ["microphone", "system"].into_iter().enumerate() {
        assert_eq!(manifest[lane]["frames"], saved_frames);
        assert_eq!(cursor.coverage[index], saved_frames);
    }
    let mut file = fs::File::open(directory.join("recording.wav")).unwrap();
    let size = file.metadata().unwrap().len();
    let layout = crate::audio::wave::inspect(&mut file, size).unwrap();
    assert_eq!(layout.frames, tip.frames);
    assert_eq!(layout.data_offset, 80);
    let mut sample = [0; 2];
    crate::native_fs::read_exact_at(&file, &mut sample, 80 + 16000 * 2).unwrap();
    // Received zero-valued PC audio still participates in the interval mean.
    assert_eq!(i16::from_le_bytes(sample), 2048);
    let diagnostics: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("capture-clock.json")).unwrap()).unwrap();
    assert_eq!(diagnostics["microphone"]["estimatedPackets"], 499);
    assert_eq!(
        diagnostics["microphone"]["firstAnomalies"][0]["reason"],
        "overlapping_timestamp"
    );
}
#[test]
#[ignore = "requires the isolated, completed all-model QA root"]
fn windows_real_model_body_deletion_keeps_history_and_other_packages() {
    let root = PathBuf::from(std::env::var_os("MON_WINDOWS_INTEGRATION_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    assert!(root.ends_with("windows-parity/model-validation"));
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("model-state.json")).unwrap()).unwrap();
    let id = state["windows-whisper-194-medium"]["package"]
        .as_str()
        .unwrap();
    let other = state["windows-whisper-194-large-v3-turbo"]["package"]
        .as_str()
        .unwrap();
    let storage = Storage::open_with_models(root.join("data"), root.join("models")).unwrap();
    let catalog = storage.list_model_placements().unwrap();
    let entry = catalog.iter().find(|entry| entry.package_id == id).unwrap();
    let controller = crate::analysis_worker::AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, &|| false)
        .unwrap();
    let mut deletion = crate::storage::deletion::models::operations::Prepared::fresh(
        &storage,
        &root.join("models"),
        id,
        &entry.review_hash,
        &lease,
        &|| false,
    )
    .unwrap();
    let preview = deletion.preview();
    assert!(preview.execute_allowed, "{:?}", preview.resume_reason);
    assert!(deletion
        .execute(
            &storage,
            &lease,
            &preview.confirmation_id,
            false,
            &|| true,
            &|_| {}
        )
        .is_err());
    assert!(root.join("models").join(id).is_dir());
    let receipt = deletion
        .execute(
            &storage,
            &lease,
            &preview.confirmation_id,
            false,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.body_deleted);
    assert!(receipt.history_retained);
    assert!(root.join("models").join(other).is_dir());
    assert!(storage
        .list_model_placements()
        .unwrap()
        .iter()
        .any(|entry| entry.package_id == id));
}
#[test]
#[ignore = "requires SHA-verified real model assets in MON_WINDOWS_PARITY_ASSETS"]
fn windows_real_speaker_embedding_cpu_and_resident_reuse() {
    use crate::local_engine::Fingerprint;
    let index: serde_json::Value = serde_json::from_slice(
        &fs::read(std::env::var_os("MON_WINDOWS_PARITY_ASSETS").unwrap()).unwrap(),
    )
    .unwrap();
    let asset = |role: &str| {
        Fingerprint::capture(
            Path::new(
                index
                    .as_object()
                    .unwrap()
                    .values()
                    .find(|v| v["role"] == role)
                    .unwrap()["path"]
                    .as_str()
                    .unwrap(),
            ),
            &|| false,
        )
        .unwrap()
    };
    let package = crate::windows_runtime::resources().unwrap().join("sherpa");
    let mut libraries = fs::read_dir(&package)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|v| v == "dll"))
        .collect::<Vec<_>>();
    libraries.sort();
    let engine = crate::diarization::sherpa::SherpaConfig {
        executable: Fingerprint::capture(
            &package.join("sherpa-onnx-offline-speaker-diarization.exe"),
            &|| false,
        )
        .unwrap(),
        segmentation_model: asset("segmentation"),
        embedding_model: asset("speaker_embedding"),
        runtime_libraries: libraries
            .iter()
            .map(|p| Fingerprint::capture(p, &|| false).unwrap())
            .collect(),
        threads: 2,
        cluster_threshold_milli: 500,
        window_shift_milli: 100,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
        backend: None,
    };
    let extractor = crate::diarization::embedding::ExtractorConfig::capture(
        &crate::windows_runtime::embedding().unwrap(),
        &engine,
    )
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("声の特徴量 日本語");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let mut bytes = crate::transcription::wave::wav_header(64000).to_vec();
    for n in 0..64000 {
        bytes.extend_from_slice(
            &(((n as f64 * 330.0 * std::f64::consts::TAU / 16000.0).sin() * 4096.0) as i16)
                .to_le_bytes(),
        );
    }
    fs::write(root.join("input.wav"), bytes).unwrap();
    let wave = Fingerprint::capture(&root.join("input.wav"), &|| false).unwrap();
    let mut vectors = Vec::new();
    for resident in [false, true] {
        let snapshot = resident.then(|| {
            crate::local_engine::resident::prepare_installed(&root, "sherpa")
                .unwrap()
                .unwrap()
        });
        let _scope = crate::local_engine::resident::Scope::enter(&root, snapshot.as_ref()).unwrap();
        for unit in 0..2 {
            let path = root.join(format!("{resident}-{unit}"));
            fs::create_dir(&path).unwrap();
            let output = crate::diarization::embedding::run(
                &extractor,
                &engine,
                &wave,
                0,
                64000,
                &path,
                Duration::from_secs(60),
                &|| false,
            )
            .unwrap()
            .unwrap();
            let vector = output.vector(0, 64000).unwrap().unwrap();
            vectors.push(crate::voice::normalize(&vector).unwrap());
        }
    }
    assert!(vectors.iter().all(|vector| vector.len() == vectors[0].len()
        && vector
            .iter()
            .zip(&vectors[0])
            .all(|(a, b)| (a - b).abs() < 1e-5)));
    eprintln!("CPU native helper and resident extractor produced identical {}-dimensional normalized vectors",vectors[0].len());
}
#[test]
#[ignore = "requires --raw-four-hour-fixture output in MON_WINDOWS_RAW_FIXTURE"]
fn windows_four_hour_raw_prefix_sha_clock_and_bounded_groups() {
    let directory = PathBuf::from(std::env::var_os("MON_WINDOWS_RAW_FIXTURE").unwrap())
        .canonicalize()
        .unwrap();
    crate::windows_files::set_private(&directory).unwrap();
    // The independent producer fixture inherits the test user's ACL. Apply the
    // production private-file contract before opening its exact declared files.
    for entry in fs::read_dir(&directory).unwrap() {
        crate::windows_files::set_private(&entry.unwrap().path()).unwrap();
    }
    let prefix = crate::recording_segments::Prefix::read_optional(
        crate::input_levels::open_capture_directory(&directory).unwrap(),
        "6ed98cb6-1658-4e35-ab1c-6c98d82abc58",
        crate::recording_segments::Lane::Microphone,
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(prefix.frames(), 691200000);
    let groups = prefix.flac_groups(9_000_000_000_000).unwrap();
    assert_eq!(groups.len(), 240);
    assert!(groups
        .iter()
        .all(|group| group.frames <= 48000 * 60 && group.clock_segments.len() <= 1024));
    prefix.verify_unchanged(&|| false).unwrap();
    eprintln!(
        "Verified 4-hour raw PCM SHA chain, exact clocks and {} bounded FLAC groups",
        groups.len()
    );
}
#[test]
fn windows_chapter_m4a_fixtures_decode_without_external_fixture_generation() {
    let fixtures =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/audio-import");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let helper = crate::local_engine::Fingerprint::capture(&helper(), &|| false).unwrap();
    for codec in ["aac", "alac"] {
        let original = fixtures
            .join(format!("chapters-{codec}.m4a"))
            .canonicalize()
            .unwrap();
        let before = fs::read(&original).unwrap();
        let selected = crate::audio_import::inspect(&original, &helper, &root, &|| false).unwrap();
        assert_eq!(selected.info.codec, codec);
        assert_eq!(selected.info.sample_rate, 48000);
        assert_eq!(selected.info.channels, 1);
        assert!((48000..=49152).contains(&selected.info.frames));
        let storage = Storage::open(root.join(codec)).unwrap();
        let imported = crate::audio_import::import(
            &storage,
            selected,
            &helper,
            codec,
            &Uuid::new_v4().to_string(),
            &|| false,
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(imported.state, "ready");
        assert_eq!(
            storage
                .recorded_audio_plan(&imported.meeting_id)
                .unwrap()
                .tracks
                .len(),
            1
        );
        assert_eq!(fs::read(original).unwrap(), before);
    }
}

#[test]
#[ignore = "requires independent fixture files in MON_WINDOWS_IMPORT_FIXTURES"]
fn windows_real_import_four_formats_aac_alac_and_invalid_containers() {
    let fixtures = PathBuf::from(std::env::var_os("MON_WINDOWS_IMPORT_FIXTURES").unwrap())
        .canonicalize()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let storage = Storage::open(root.join("取り込み先 日本語")).unwrap();
    let helper = crate::local_engine::Fingerprint::capture(&helper(), &|| false).unwrap();
    for name in [
        "pcm.wav",
        "float.wav",
        "audio.mp3",
        "audio.flac",
        "aac.m4a",
        "alac.m4a",
    ] {
        let original = fixtures.join(name);
        let before = crate::local_engine::Fingerprint::capture(&original, &|| false).unwrap();
        let selected = crate::audio_import::inspect(&original, &helper, &root, &|| false).unwrap();
        assert!((3_900_000..=4_100_000).contains(&selected.info.duration_us));
        let imported = crate::audio_import::import(
            &storage,
            selected,
            &helper,
            name,
            &Uuid::new_v4().to_string(),
            &|| false,
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(imported.state, "ready");
        let base = storage.audio_import_directory(&imported).unwrap();
        let manifest: crate::audio_import::ImportManifest =
            serde_json::from_slice(&fs::read(base.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest.schema_version, 4);
        manifest.validate_format().unwrap();
        assert!(base.join("recording.wav").is_file());
        assert!(!base.join("audio.flac").exists());
        assert!(!base.join("decoded.caf").exists());
        assert!(!base.join("decoded-voice.caf").exists());
        assert_eq!(
            before,
            crate::local_engine::Fingerprint::capture(&original, &|| false).unwrap()
        );
        let plan = storage.recorded_audio_plan(&imported.meeting_id).unwrap();
        assert_eq!(plan.tracks.len(), 1);
        assert!(storage
            .verify_asset(&plan.tracks[0].chunks[0].asset_id)
            .unwrap());
    }
    for name in ["video.m4a", "two-tracks.m4a"] {
        let original = fixtures.join(name);
        let before = fs::read(&original).unwrap();
        assert!(crate::audio_import::inspect(&original, &helper, &root, &|| false).is_err());
        assert_eq!(fs::read(original).unwrap(), before);
    }
    let original = fixtures.join("pcm.wav");
    let selected = crate::audio_import::inspect(&original, &helper, &root, &|| false).unwrap();
    let cancelled = std::cell::Cell::new(false);
    assert!(crate::audio_import::import(
        &storage,
        selected,
        &helper,
        "取消",
        &Uuid::new_v4().to_string(),
        &|| cancelled.get(),
        &|phase, _| {
            if phase == "copying" {
                cancelled.set(true);
            }
        }
    )
    .is_err());
    assert!(original.is_file());
    let archive = root.join("imports.monbackup");
    storage.create_backup_archive(&archive, &|| false).unwrap();
    let restored = Storage::open(root.join("復元先")).unwrap();
    let restore = restored
        .prepare_additive_restore(&archive, &|| false, &|_| {})
        .unwrap();
    let result = restore
        .publish(
            &restored,
            &restore.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert!(result.meeting_ids.len() >= 6);
}
#[test]
#[ignore = "requires SHA-verified real model assets in MON_WINDOWS_PARITY_ASSETS"]
fn windows_real_worker_reuses_cpu_model_and_runs_available_vulkan() {
    let assets: serde_json::Value = serde_json::from_slice(
        &fs::read(std::env::var_os("MON_WINDOWS_PARITY_ASSETS").unwrap()).unwrap(),
    )
    .unwrap();
    let tiny = &assets["be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21"];
    let model = crate::local_engine::Fingerprint::capture(
        Path::new(tiny["path"].as_str().unwrap()),
        &|| false,
    )
    .unwrap();
    assert_eq!(
        model.sha256,
        "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21"
    );
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("常駐ワーカー 日本語");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let snapshot = crate::local_engine::resident::prepare_installed(&root, "whisper")
        .unwrap()
        .unwrap();
    let config = crate::transcription::asr::AsrConfig {
        backend: None,
        executable: crate::local_engine::resident::resolve(&snapshot, &root).unwrap(),
        model,
        vad_model: None,
        vad_options: None,
        threads: 2,
        use_gpu: false,
    };
    let mut pcm = Vec::new();
    for n in 0..32000 {
        pcm.extend_from_slice(
            &(((n as f64 * 440.0 * std::f64::consts::TAU / 16000.0).sin() * 2048.0) as i16)
                .to_le_bytes(),
        );
    }
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&32000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(&pcm);
    let mut logs = Vec::new();
    {
        let _scope = crate::local_engine::resident::Scope::enter(&root, Some(&snapshot)).unwrap();
        for index in 0..2 {
            use std::os::windows::ffi::OsStrExt;
            let prefix = format!("区間 {index} ");
            // Physical directory length 251, log path length 262: reproduce
            // the Store installation's failure while keeping CWD under 260.
            let length =
                root.as_os_str().encode_wide().count() - 4 + 1 + prefix.encode_utf16().count();
            let unit = root.join(format!(
                "{prefix}{}",
                "x".repeat(251usize.saturating_sub(length))
            ));
            assert!(unit.join("stdout.log").as_os_str().encode_wide().count() > 264);
            fs::create_dir(&unit).unwrap();
            fs::write(unit.join("input.wav"), &wav).unwrap();
            crate::transcription::whisper::run_unit(
                &config,
                &unit,
                2_000_000,
                Duration::from_secs(60),
                &|| false,
            )
            .unwrap()
            .unwrap();
            // The worker stays alive, but completed unit logs must no longer
            // have writable handles when the parent seals their provenance.
            for name in ["stdout.log", "stderr.log"] {
                crate::restored_processing::read_local(&unit.join(name), 4 * 1024 * 1024, &|| {
                    false
                })
                .unwrap();
            }
            logs.push(fs::read_to_string(unit.join("stderr.log")).unwrap());
        }
    }
    let pid = |log: &str| {
        log.lines()
            .find_map(|line| {
                line.strip_prefix("mon_session: pid=")
                    .and_then(|rest| rest.split_whitespace().next())
            })
            .unwrap()
            .to_owned()
    };
    assert_eq!(pid(&logs[0]), pid(&logs[1]));
    assert!(logs[1].contains("reusing model"));
    let adapters = crate::gpu::adapters();
    eprintln!(
        "Vulkan adapters: {}",
        serde_json::to_string(&adapters).unwrap()
    );
    if adapters.is_empty() {
        eprintln!("No Vulkan hardware available; GPU inference remains unverified");
        return;
    }
    let unit = root.join("GPU 試行");
    fs::create_dir(&unit).unwrap();
    fs::write(unit.join("input.wav"), &wav).unwrap();
    let _scope = crate::local_engine::resident::Scope::enter(&root, Some(&snapshot)).unwrap();
    let mut gpu = config;
    gpu.use_gpu = true;
    crate::transcription::whisper::run_unit(
        &gpu,
        &unit,
        2_000_000,
        Duration::from_secs(60),
        &|| false,
    )
    .unwrap()
    .unwrap();
    let log = fs::read_to_string(unit.join("stderr.log")).unwrap();
    assert!(log.contains("using Vulkan0 backend"));
    assert!(adapters.iter().any(|adapter| log.contains(&adapter.name)));
}
fn synthetic_recording(scenario: &str) -> (tempfile::TempDir, Storage, String, String, PathBuf) {
    synthetic_recording_result(scenario, true)
}
fn synthetic_recording_result(
    scenario: &str,
    normal: bool,
) -> (tempfile::TempDir, Storage, String, String, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let storage = Storage::open(root.join("会議データ")).unwrap();
    let meeting = storage.create_meeting("合成入力の回復試験").unwrap();
    let config = crate::storage::RecordingConfig {
        mode: "system".into(),
        backend: "wasapi".into(),
        target_pids: vec![],
        microphone_device_uid: None,
        target_application_identity: None,
    };
    let session = storage
        .prepare_recording(&meeting.id, &config, &Uuid::new_v4().to_string())
        .unwrap();
    let output = storage
        .root()
        .join("meetings")
        .join(&meeting.id)
        .join("audio")
        .join(&session.id);
    fs::create_dir_all(&output).unwrap();
    let mut child = Command::new(helper())
        .args(["--capture-format", "wav-v1"])
        .arg("--backend")
        .arg("wasapi")
        .arg("--output")
        .arg(&output)
        .args(["--mode", "system", "--parent-pid"])
        .arg(std::process::id().to_string())
        .arg("--input-level-owner")
        .arg(&session.id)
        .args(["--synthetic", "--scenario", scenario])
        .spawn()
        .unwrap();
    storage.mark_recording_started(&session.id).unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(15) {
            child.kill().unwrap();
            panic!("synthetic capture timed out");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(status.success(), normal);
    storage
        .request_recording_stop(&session.id, &Uuid::new_v4().to_string())
        .unwrap();
    if normal {
        storage.finalize_recording(&session.id).unwrap();
    } else {
        storage.interrupt_recording(&session.id).unwrap();
        storage
            .finalize_available_recording(&session.id, &|| false)
            .unwrap();
    }
    (temp, storage, meeting.id, session.id, output)
}
#[test]
fn windows_delayed_endpoint_packets_keep_recording_and_preserve_pcm_with_clock_evidence() {
    let (_temp, storage, meeting, _session, output) =
        synthetic_recording_result("endpoint-switch-late", true);
    let diagnostics: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("capture-clock.json")).unwrap()).unwrap();
    assert!(
        diagnostics["endpointAlignment"]["latePackets"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        diagnostics["endpointAlignment"]["lateFrames"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        diagnostics["endpointAlignment"]["ranges"]
            .as_array()
            .unwrap()
            .len()
            <= 32
    );
    assert_eq!(diagnostics["endpointAlignment"]["discardedFrames"], 0);
    for counter in ["retimedPackets", "retimedFrames", "clockAdjustmentFrames"] {
        assert!(diagnostics["endpointAlignment"][counter].as_u64().unwrap() > 0);
    }
    assert!(diagnostics["endpointAlignment"]["ranges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|range| range["reason"] == "clock_rebased"
            && range["mappedStartQpc100ns"].as_u64().unwrap()
                > range["startQpc100ns"].as_u64().unwrap()));
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["state"], "saved");
    assert!(manifest["errors"].as_array().unwrap().is_empty());
    assert_eq!(manifest["timingEstimated"], true);
    assert_eq!(manifest["microphone"]["frames"], 80_000);
    assert!(manifest["system"]["frames"].as_u64().unwrap() >= 80_000);
    let tip: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("single-wav.json")).unwrap()).unwrap();
    assert!(tip["frames"].as_u64().unwrap() >= 80_000);
    assert_eq!(tip["producerClosed"], true);
    assert!(output.join("wav-00000001.json").is_file());
    storage.verify_canonical_audio(&meeting, &|| false).unwrap();
}

#[test]
fn windows_endpoint_phase_and_batched_arrivals_keep_continuous_pcm() {
    let (_temp, storage, meeting, _session, output) = synthetic_recording("endpoint-continuity");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["system"]["frames"], 80_000);
    let maps = manifest["system"]["clockSegments"].as_array().unwrap();
    for pair in maps.windows(2) {
        assert!(
            pair[1]["timelineStartUs"].as_i64().unwrap()
                - pair[0]["timelineEndUs"].as_i64().unwrap()
                <= 1,
            "received PC audio acquired a synthetic capture gap"
        );
    }
    let diagnostics: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("capture-clock.json")).unwrap()).unwrap();
    assert_eq!(diagnostics["endpointAlignment"]["lateFrames"], 0);
    assert_eq!(diagnostics["endpointAlignment"]["discardedFrames"], 0);
    storage.verify_canonical_audio(&meeting, &|| false).unwrap();
}

#[test]
fn windows_simultaneous_device_switches_and_stop_immediately_after_recovery_save() {
    let (_temp, storage, meeting, session, output) = synthetic_recording("device-switch-stop");
    let history = crate::input_status::journal::Reader::pin(&output.canonicalize().unwrap())
        .unwrap()
        .read(&session)
        .unwrap();
    let history = serde_json::to_value(history).unwrap();
    assert_eq!(history["sealed"], true);
    for input in ["microphoneHistory", "systemHistory"] {
        assert_eq!(history[input]["lastSequence"], 4);
        assert_eq!(history[input]["events"][3]["kind"], "recovered");
        assert_eq!(history[input]["events"][3]["status"]["sourceEpoch"], 3);
    }
    storage.verify_canonical_audio(&meeting, &|| false).unwrap();
    let (plan, known) = storage.recorded_analysis_input(&meeting).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    assert_eq!(plan.tracks[0].kind, "processed");
    assert!(
        !known.unwrap().gaps.is_empty(),
        "unreceived intervals must remain recorded"
    );
}

#[test]
fn windows_parity_independent_input_recovery_and_sealed_history() {
    let (_temp, storage, meeting, session, output) = synthetic_recording("input-recovery");
    let history = crate::input_status::journal::Reader::pin(&output.canonicalize().unwrap())
        .unwrap()
        .read(&session)
        .unwrap();
    let history = serde_json::to_value(history).unwrap();
    assert_eq!(history["sealed"], true);
    for input in ["microphoneHistory", "systemHistory"] {
        assert_eq!(history[input]["lastSequence"], 2);
        assert_eq!(history[input]["events"][0]["kind"], "interrupted");
        assert_eq!(history[input]["events"][1]["kind"], "recovered");
        assert_eq!(history[input]["events"][1]["status"]["sourceEpoch"], 2);
    }
    let (plan, known) = storage.recorded_analysis_input(&meeting).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    assert_eq!(plan.tracks[0].kind, "processed");
    assert!(known.unwrap().gaps.iter().all(|g| g.track_index == 0));
    storage.verify_canonical_audio(&meeting, &|| false).unwrap();
}
#[test]
fn windows_parity_missing_microphone_keeps_pc_audio() {
    let (_temp, storage, meeting, _session, output) = synthetic_recording("system-only");
    let (plan, _) = storage.recorded_analysis_input(&meeting).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    assert_eq!(plan.tracks[0].kind, "processed");
    assert!(!output.join("microphone.caf").exists());
    assert!(!output.join("system.caf").exists());
    storage.verify_canonical_audio(&meeting, &|| false).unwrap();
}
#[test]
fn windows_model_directory_keeps_existing_bytes_and_rejects_links_and_parent_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let directory = Directory::root(&root.join("models")).unwrap();
    let (mut file, _) = directory.create("nested/model.bin").unwrap();
    use std::io::Write;
    file.write_all(b"original").unwrap();
    file.sync_all().unwrap();
    drop(file);
    assert!(directory.create("nested/model.bin").is_err());
    assert!(directory.create("../outside").is_err());
    assert!(directory.create("C:/outside").is_err());
    assert!(fs::rename(directory.path(), root.join("moved")).is_err());
    fs::hard_link(
        directory.path().join("nested/model.bin"),
        root.join("alias"),
    )
    .unwrap();
    assert!(crate::model_inspection::Source::open(directory.path(), "nested/model.bin").is_err());
    assert_eq!(
        fs::read(directory.path().join("nested/model.bin")).unwrap(),
        b"original"
    );
}
#[test]
fn windows_capture_stop_restores_current_audio_without_capture_history() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = Storage::open_with_models(root.join("data"), root.join("models")).unwrap();
    let meeting = store.create_meeting("Windows synthetic capture").unwrap();
    let config = crate::storage::RecordingConfig {
        mode: "system".into(),
        backend: "wasapi".into(),
        target_pids: vec![],
        microphone_device_uid: None,
        target_application_identity: None,
    };
    let session = store
        .prepare_recording(&meeting.id, &config, &Uuid::new_v4().to_string())
        .unwrap();
    let output = store
        .root()
        .join("meetings")
        .join(&meeting.id)
        .join("audio")
        .join(&session.id);
    fs::create_dir_all(&output).unwrap();
    let mut child = Command::new(helper())
        .args(["--capture-format", "wav-v1"])
        .arg("--backend")
        .arg("wasapi")
        .arg("--output")
        .arg(&output)
        .args(["--mode", "system", "--parent-pid"])
        .arg(std::process::id().to_string())
        .arg("--input-level-owner")
        .arg(&session.id)
        .arg("--until-stopped")
        .arg("--synthetic")
        .arg("--synthetic-clock-cases")
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if output.join("input-levels.json").is_file() && output.join("input-status.json").is_file()
        {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(child.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(25));
    }
    let mut levels = crate::input_levels::LevelReader::default();
    assert!(levels
        .read(&output.canonicalize().unwrap(), &session.id)
        .is_ok());
    let mut status =
        crate::input_status::StatusReader::pin(&output.canonicalize().unwrap()).unwrap();
    assert!(status.read(&session.id, Some("main")).unwrap().connected());
    store.mark_recording_started(&session.id).unwrap();
    // Exercise the live IPC polling path too, including a Windows reader that
    // briefly prevents replacement of the exact file from the reported failure.
    use std::os::windows::fs::OpenOptionsExt;
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(output.join("input-status.json"))
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(held);
    });
    let observing = Instant::now();
    while observing.elapsed() < Duration::from_millis(900) {
        levels
            .read(&output.canonicalize().unwrap(), &session.id)
            .unwrap();
        assert!(status.read(&session.id, Some("main")).unwrap().connected());
        std::thread::sleep(Duration::from_millis(25));
    }
    release.join().unwrap();
    store
        .request_recording_stop(&session.id, &Uuid::new_v4().to_string())
        .unwrap();
    fs::write(output.join("stop.request"), b"").unwrap();
    while child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(child.wait().unwrap().success());
    let diagnostic_bytes = fs::read(output.join("capture-clock.json")).unwrap();
    let diagnostic: serde_json::Value = serde_json::from_slice(&diagnostic_bytes).unwrap();
    assert_eq!(diagnostic["state"], "saved");
    for lane in ["microphone", "system"] {
        assert_eq!(diagnostic[lane]["equalTimestampPackets"], 1);
        assert_eq!(diagnostic[lane]["reversedTimestampPackets"], 2);
        assert_eq!(diagnostic[lane]["timestampErrorPackets"], 1);
        assert!(diagnostic[lane]["savedFrames"].as_u64().unwrap() > 480 * 7);
        assert_eq!(
            diagnostic[lane]["savedFrames"].as_u64().unwrap(),
            diagnostic[lane]["observedPackets"].as_u64().unwrap() * 480
        );
    }
    store.finalize_recording(&session.id).unwrap();
    assert_eq!(
        store.get_meeting(&meeting.id).unwrap().unwrap().lifecycle,
        "recorded"
    );
    let (plan, known) = store.recorded_analysis_input(&meeting.id).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    let known = known.unwrap();
    for track in 0..1 {
        assert!(known.gaps.iter().any(|gap| gap.track_index == track
            && gap.start_us == 70_000
            && gap.end_us == 90_000
            && gap.reason_code == "meeting_input_missing"
            && !gap.recovered));
    }
    for track in &plan.tracks {
        for chunk in &track.chunks {
            assert!(store.verify_asset(&chunk.asset_id).unwrap());
        }
    }
    let archive = root.join("recording-roundtrip.monbackup");
    store.create_backup_archive(&archive, &|| false).unwrap();
    let destination = Storage::open(root.join("restored-data")).unwrap();
    let restore = destination
        .prepare_additive_restore(&archive, &|| false, &|_| {})
        .unwrap();
    let receipt = restore
        .publish(
            &destination,
            &restore.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert_eq!(receipt.meeting_ids.len(), 1);
    let restored_meeting = &receipt.meeting_ids[0];
    let (restored_plan, restored_known) = destination
        .recorded_analysis_input(restored_meeting)
        .unwrap();
    assert_eq!(restored_plan.tracks.len(), 1);
    destination
        .verify_canonical_audio(restored_meeting, &|| false)
        .unwrap();
    let original_track = &plan.tracks[0];
    let restored_track = &restored_plan.tracks[0];
    assert_eq!(restored_track.chunks.len(), 1);
    assert_eq!(restored_track.end_us, original_track.end_us);
    let original_chunk = &original_track.chunks[0];
    let restored_chunk = &restored_track.chunks[0];
    assert_eq!(restored_chunk.frames, original_chunk.frames);
    assert_eq!(restored_chunk.size, original_chunk.size);
    assert_eq!(restored_chunk.hash, original_chunk.hash);
    assert_eq!(restored_known.as_ref(), Some(&known));
    let restored_session: String =
        mon_storage::test_support::database::recording_session_id(&destination, restored_meeting);
    assert_ne!(restored_session, session.id);
    // Portable restore does not synthesize local input diagnostics.
    assert!(destination
        .closed_input_recordings(None)
        .unwrap()
        .0
        .is_empty());
    assert_eq!(
        fs::read(output.join("capture-clock.json")).unwrap(),
        diagnostic_bytes,
        "backup and restore must preserve the original local capture diagnostics"
    );
    store
        .ensure_meeting_mix(&meeting.id, &|| false, &|_, _| {})
        .unwrap();
    let (mix, _) = store.recorded_analysis_input(&meeting.id).unwrap();
    assert_eq!(mix.tracks.len(), 1);
    assert_eq!(mix.tracks[0].kind, "processed");
}
#[test]
fn windows_bundled_model_catalog_is_complete_and_target_bound() {
    let root = crate::windows_runtime::resources().unwrap();
    let options = crate::model_official_catalog::options_windows(&root).unwrap();
    assert_eq!(options.len(), 14);
    if let Some(path) = std::env::var_os("MON_WINDOWS_MODEL_OPTIONS") {
        // Feed the exact IPC shape and Rust digests to the production TS reader.
        fs::write(path, serde_json::to_vec(&options).unwrap()).unwrap();
    }
    let bytes = crate::windows_runtime::catalog(&root).unwrap();
    let choices: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(choices.len(), 14);
    let mut engines = std::collections::BTreeMap::new();
    for choice in choices {
        let recipe =
            Recipe::parse(serde_json::to_vec(&choice["recipe"]).unwrap().as_slice()).unwrap();
        recipe.review().unwrap();
        crate::windows_runtime::validate_recipe(&root, &recipe).unwrap();
        assert_eq!(
            recipe.manifest.target,
            crate::model_inspection::Target::WindowsX86_64
        );
        if recipe.manifest.engine == crate::model_inspection::Engine::Asr {
            assert_eq!(
                recipe.manifest.backend.as_ref().unwrap().id,
                crate::transcription::asr::TRANSDUCER
            );
        }
        *engines
            .entry(
                choice["recipe"]["manifest"]["engine"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
            .or_insert(0) += 1;
    }
    assert_eq!(
        engines,
        [
            ("asr", 2),
            ("llama.cpp", 5),
            ("sherpa-onnx", 4),
            ("whisper.cpp", 3)
        ]
        .into_iter()
        .map(|(engine, count)| (engine.to_owned(), count))
        .collect()
    );
}

#[test]
#[ignore = "downloads fixed real model weights into an explicitly provided isolated QA directory"]
fn windows_real_models_download_place_check_and_apply() {
    let _installed = crate::local_engine::resident::InstalledAdmission::enter();
    #[derive(serde::Deserialize)]
    struct Choice {
        id: String,
        recipe: Recipe,
    }
    let root = PathBuf::from(
        std::env::var_os("MON_WINDOWS_INTEGRATION_ROOT").expect("isolated QA directory required"),
    );
    fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let store = Storage::open_with_models(root.join("data"), root.join("models")).unwrap();
    let bundle = crate::windows_runtime::resources().unwrap();
    let choices: Vec<Choice> =
        serde_json::from_slice(&crate::windows_runtime::catalog(&bundle).unwrap()).unwrap();
    let state_path = root.join("model-state.json");
    let mut state: serde_json::Value = fs::read(&state_path)
        .ok()
        .map(|b| serde_json::from_slice(&b).unwrap())
        .unwrap_or(serde_json::json!({}));
    let offline = std::env::var_os("MON_WINDOWS_PARITY_ASSETS")
        .map(|path| serde_json::from_slice::<serde_json::Value>(&fs::read(path).unwrap()).unwrap());
    let ids = if offline.is_some() {
        choices.iter().map(|c| c.id.as_str()).collect::<Vec<_>>()
    } else {
        vec![
            "windows-whisper-194-medium",
            "windows-whisper-194-large-v3-turbo",
            "windows-sherpa-1138-pyannote3-eres2net-base",
            "windows-sherpa-1138-pyannote3-int8-titanet-small",
            "windows-llama-b11533-qwen3-4b-q4km",
        ]
    };
    for id in ids {
        let choice = choices.iter().find(|c| c.id == id).unwrap();
        let hash = choice.recipe.hash().unwrap();
        let download = if state[id]["recipeHash"] == hash && state[id]["download"].is_string() {
            state[id]["download"].as_str().unwrap().to_owned()
        } else {
            let operation = Uuid::new_v4().to_string();
            let mut latest = Instant::now();
            eprintln!("Downloading {id}");
            if let Some(index) = &offline {
                crate::model_download::windows_offline_parity_stage(
                    &root.join("downloads"),
                    &bundle,
                    &operation,
                    &choice.recipe,
                    &hash,
                    index,
                )
                .unwrap();
            } else {
                crate::model_download::download_platform(
                    &root.join("downloads"),
                    &bundle,
                    None,
                    &operation,
                    &choice.recipe,
                    &hash,
                    &|| false,
                    &mut |done, total| {
                        if latest.elapsed().as_secs() >= 5 || done == total {
                            eprintln!("{id}: {done}/{total}");
                            latest = Instant::now();
                        }
                    },
                )
                .unwrap();
            }
            state[id] = serde_json::json!({"recipeHash":hash,"download":operation});
            fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
            operation
        };
        let readback =
            crate::model_download::readback(&root.join("downloads"), &download, &hash, &|| false)
                .unwrap();
        let review = readback
            .receipt
            .as_ref()
            .expect("completed model download")
            .report
            .review_hash
            .clone();
        // Readback pins the staged files; Windows cannot move them until it is dropped.
        drop(readback);
        let package = state[id]["package"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        crate::model_download::place(
            &store,
            &root.join("models"),
            &root.join("downloads"),
            &download,
            &hash,
            &package,
            &review,
            &|| false,
        )
        .unwrap();
        state[id]["package"] = serde_json::json!(package);
        fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
        let check = state[id]["check"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        eprintln!("Compatibility check {id}");
        let summary = crate::model_compatibility::check(
            &store,
            &root.join("models"),
            &check,
            &package,
            &review,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            summary.state,
            crate::model_compatibility::CheckState::Succeeded,
            "{:?}",
            summary
        );
        state[id]["check"] = serde_json::json!(check);
        fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
        let preview = crate::model_application::preview_with_vad(
            &store,
            &root.join("models"),
            crate::storage::model_profiles::ProfileName::Standard,
            &package,
            &review,
            &check,
            None,
            None,
            None,
            &|| false,
        )
        .unwrap();
        crate::model_application::apply(
            &store,
            &root.join("models"),
            &Uuid::new_v4().to_string(),
            &preview,
            &|| false,
        )
        .unwrap();
        eprintln!("Verified and applied {id}");
    }
    crate::analysis_flow::prepare(&store, "standard", &|| false).unwrap();
}

#[test]
#[ignore = "requires isolated real-model QA and Japanese synthetic speech, never a microphone"]
fn windows_saved_speech_runs_transcription_diarization_and_minutes() {
    let _installed = crate::local_engine::resident::InstalledAdmission::enter();
    let root = PathBuf::from(
        std::env::var_os("MON_WINDOWS_INTEGRATION_ROOT").expect("isolated QA directory required"),
    )
    .canonicalize()
    .unwrap();
    let store = Storage::open_with_models(root.join("data"), root.join("models")).unwrap();
    let sample = PathBuf::from(
        std::env::var_os("MON_WINDOWS_QA_SAMPLE").expect("Japanese PCM16 WAV fixture required"),
    );
    // The speech fixture may contain an INFO/LIST chunk. Decode this fixed test
    // fixture without relaxing the application's normalized-WAV contract.
    let bytes = fs::read(sample).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let mut position = 12;
    let mut samples = None;
    while position + 8 <= bytes.len() {
        let size =
            u32::from_le_bytes(bytes[position + 4..position + 8].try_into().unwrap()) as usize;
        let start = position + 8;
        let end = start.checked_add(size).unwrap();
        assert!(end <= bytes.len());
        if &bytes[position..position + 4] == b"data" {
            samples = Some(&bytes[start..end]);
            break;
        }
        position = end + (size % 2);
    }
    assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 1);
    let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let channels = u32::from(u16::from_le_bytes(bytes[22..24].try_into().unwrap()));
    assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 16);
    let samples = samples.unwrap();
    let frames = samples.len() as u64 / (2 * u64::from(channels));
    let pcm: Vec<u8> = samples
        .chunks_exact(2)
        .flat_map(|s| {
            (f32::from(i16::from_le_bytes(s.try_into().unwrap())) / 32768.0).to_le_bytes()
        })
        .collect();
    let meeting = store
        .create_meeting("Windows Japanese synthetic-speech end-to-end QA")
        .unwrap();
    // The sample supplies complete synthetic CAFs. Native Wasapi raw seals
    // are exercised separately with the Windows helper.
    let config = crate::storage::RecordingConfig {
        mode: "system".into(),
        backend: "screencapturekit".into(),
        target_pids: vec![],
        microphone_device_uid: None,
        target_application_identity: None,
    };
    let session = store
        .prepare_recording(&meeting.id, &config, &Uuid::new_v4().to_string())
        .unwrap();
    let output = store
        .root()
        .join("meetings")
        .join(&meeting.id)
        .join("audio")
        .join(&session.id);
    fs::create_dir_all(&output).unwrap();
    fs::write(
        output.join("microphone.caf"),
        crate::audio::tests::caf_fixture(rate, channels, 3, 32, 4, &pcm),
    )
    .unwrap();
    fs::write(
        output.join("system.caf"),
        crate::audio::tests::caf_fixture(rate, channels, 3, 32, 4, &vec![0u8; pcm.len()]),
    )
    .unwrap();
    let duration = (frames * 1_000_000 / u64::from(rate)) as i64;
    let track = serde_json::json!({"frames":frames,"sampleRate":rate,"channels":channels,"appendFailures":0,"callbackCount":1,"clockSegments":[{"sourceFrameStart":0,"sourceFrameEnd":frames,"timelineStartUs":0,"timelineEndUs":duration,"mappingJson":"{\"schema_version\":1,\"method\":\"linear\"}"}]});
    let manifest = serde_json::json!({"schemaVersion":4,"captureMode":"system","backend":"screencapturekit","targetPIDs":[],"microphoneDeviceUID":null,"targetApplicationIdentity":null,"recordingOwnerId":session.id,"inputDiagnosticsState":"unavailable","state":"saved","errors":[],"microphone":track,"system":track,"captureClock":{"domain":"mach_continuous_time","originUtcMs":1700000000000i64,"uncertaintyNs":0},"captureEnd":{"method":"acquisition_closed","microphoneClosedUs":duration,"systemClosedUs":duration,"endUs":duration}});
    fs::write(
        output.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    store.mark_recording_started(&session.id).unwrap();
    store
        .request_recording_stop(&session.id, &Uuid::new_v4().to_string())
        .unwrap();
    store.finalize_recording(&session.id).unwrap();
    crate::analysis_flow::advance(&store, &|| false, &|f| {
        eprintln!("Flow: {} {:?}", f.stage, f.error_message)
    })
    .unwrap();
    let job = store.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, "transcription");
    eprintln!("Transcribing Japanese synthetic speech");
    crate::transcription::process(&store, &job.id, &|| false, &|j| {
        eprintln!("ASR: {} {}", j.state, j.completed_units)
    })
    .unwrap()
    .unwrap();
    crate::analysis_flow::advance(&store, &|| false, &|f| {
        eprintln!("Flow: {} {:?}", f.stage, f.error_message)
    })
    .unwrap();
    // 文字起こしを公開した後に、「話者分離を実行」と同じ受付をする。
    assert!(store.load_current_analysis(&meeting.id).unwrap().is_some());
    let request = crate::storage::analysis_flows::regeneration::SeparationRequest {
        meeting_id: meeting.id.clone(),
        operation_id: Uuid::new_v4().to_string(),
        expected: store.regeneration_admission(&meeting.id).unwrap(),
        num_speakers: None,
    };
    crate::analysis_flow::separate(&store, &request, &|| false).unwrap();
    crate::analysis_flow::advance(&store, &|| false, &|f| {
        eprintln!("Flow: {} {:?}", f.stage, f.error_message)
    })
    .unwrap();
    let job = store.acquire_local_inference_job().unwrap().unwrap();
    assert_eq!(job.kind, "diarization");
    crate::diarization::process(&store, &job.id, &|| false, &|j| {
        eprintln!("Diarization: {}", j.state)
    })
    .unwrap()
    .unwrap();
    for flow in store.ready_analysis_flows().unwrap() {
        store
            .publish_regenerated_flow(&meeting.id, &flow.id, flow.lock_version, None, || {
                crate::analysis_flow::prepare_followup(&store)
            })
            .unwrap();
    }
    let current = store.load_current_analysis(&meeting.id).unwrap().unwrap();
    assert!(!current.utterances.is_empty());
    let preferences = store.minutes_preferences().unwrap().payload.standard;
    let engine = crate::generation::llama::LlamaConfig {
        executable: crate::local_engine::Fingerprint::capture(
            Path::new(&preferences.executable_path),
            &|| false,
        )
        .unwrap(),
        model: crate::local_engine::Fingerprint::capture(
            Path::new(&preferences.model_path),
            &|| false,
        )
        .unwrap(),
        threads: preferences.threads,
        context_tokens: preferences.context_tokens,
        prediction_tokens: preferences.prediction_tokens,
        gpu_layers: 0,
        seed: preferences.seed,
    };
    let request = crate::storage::MinutesJobRequest {
        meeting_id: meeting.id.clone(),
        operation_id: Uuid::new_v4().to_string(),
        expected_analysis_id: current.id.clone(),
        expected_content_hash: current.content_hash.clone(),
        expected_meeting_lock_version: store
            .get_meeting(&meeting.id)
            .unwrap()
            .unwrap()
            .lock_version,
        expected_draft: None,
    };
    let job = crate::generation::markdown_job::enqueue(
        &store,
        request,
        engine,
        "standard",
        preferences.prompt_budget,
        None,
    )
    .unwrap();
    let claimed = store
        .acquire_job_kind(Some(crate::storage::JobKind::MinutesGeneration))
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, job.id);
    crate::generation::markdown_job::process(&store, &job.id, &|| false, &|j| {
        eprintln!("Minutes: {} {}", j.state, j.completed_units)
    })
    .unwrap()
    .unwrap();
    assert!(!store
        .get_minutes_markdown(&meeting.id)
        .unwrap()
        .unwrap()
        .markdown
        .is_empty());
    eprintln!(
        "Windows full analysis succeeded for isolated meeting {}",
        meeting.id
    );
}
