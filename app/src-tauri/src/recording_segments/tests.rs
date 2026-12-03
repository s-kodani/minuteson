use super::*;
use crate::audio::{flac::PcmSource, VerifiedAudio};
use serde_json::{json, Value};
use std::fs::File;

const OWNER: &str = "735027d4-a03e-43d3-830a-21e767dfaf88";

#[test]
#[ignore = "Dedicated Swift/native raw-prefix roundtrip; synthetic PCM only, no capture devices"]
fn swift_generated_recording_segments_bind_actual_storage_and_encode_flac_without_rewriting_raw() {
    let root = tempfile::tempdir().unwrap();
    let storage = crate::storage::Storage::open(root.path().to_path_buf()).unwrap();
    let meeting = storage.create_meeting("合成原音声の確定検査").unwrap();
    let config = crate::storage::RecordingConfig {
        mode: "system".into(),
        backend: "screencapturekit".into(),
        target_pids: vec![],
        microphone_device_uid: None,
        target_application_identity: None,
    };
    let session = storage
        .prepare_recording(&meeting.id, &config, "synthetic-native-raw-start")
        .unwrap();
    storage.mark_recording_started(&session.id).unwrap();
    let audio_root = root
        .path()
        .join("meetings")
        .join(&meeting.id)
        .join("audio")
        .join(&session.id);
    std::fs::create_dir_all(&audio_root).unwrap();
    let audio_root = std::fs::canonicalize(audio_root).unwrap();
    let output=std::process::Command::new("swift")
        .args(["test","--package-path",concat!(env!("CARGO_MANIFEST_DIR"),"/../../probes/macos-capture"),
            "--disable-sandbox","--filter","RawRecordingSegmentTests/testNativePrefixFixtureExportsBoundManifestForRustWithoutCaptureDevices"])
        .env("SWIFTPM_MODULECACHE_OVERRIDE","/tmp/mon-swift-module-cache")
        .env("CLANG_MODULE_CACHE_PATH","/tmp/mon-clang-module-cache")
        .env("MON_RAW_SEGMENT_FIXTURE_DIR",&audio_root)
        .env("MON_RAW_SEGMENT_FIXTURE_OWNER",&session.id)
        .output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = audio_root.join("manifest.json");
    let original = std::fs::read(&manifest).unwrap();
    let value: Value = serde_json::from_slice(&original).unwrap();
    for change in [
        "status-hash",
        "missing-status",
        "status-owner",
        "incomplete-status",
    ] {
        let mut altered = value.clone();
        match change {
            "status-hash" => {
                altered["microphone"]["rawSegments"]["lastEntrySHA256"] = json!("0".repeat(64))
            }
            "missing-status" => {
                altered["microphone"]
                    .as_object_mut()
                    .unwrap()
                    .remove("rawSegments");
            }
            "status-owner" => altered["microphone"]["rawSegments"]["ownerId"] = json!(OWNER),
            "incomplete-status" => {
                altered["microphone"]["rawSegments"]["producerClosed"] = json!(false)
            }
            _ => unreachable!(),
        }
        std::fs::write(&manifest, serde_json::to_vec(&altered).unwrap()).unwrap();
        assert!(storage.finalize_recording(&session.id).is_err(), "{change}");
        assert_eq!(
            storage
                .prepare_recording(&meeting.id, &config, "synthetic-native-raw-start")
                .unwrap()
                .state,
            "recording"
        );
    }
    std::fs::write(&manifest, &original).unwrap();
    let prefix = Prefix::read_optional(
        crate::input_levels::open_capture_directory(&audio_root).unwrap(),
        &session.id,
        Lane::Microphone,
        &crate::test_support::never_cancelled,
    )
    .unwrap()
    .unwrap();
    assert_eq!(prefix.frames(), 68_000);
    let first = std::fs::read(audio_root.join("raw-microphone-00000001.caf")).unwrap();
    let pointer = std::fs::read(audio_root.join("raw-microphone.json")).unwrap();
    let check = || false;
    let mut source = prefix.source(0, 2, &check).unwrap();
    let path = audio_root.join("native-derived.flac");
    let saved =
        crate::audio::flac::write_segment(&mut source, 0, prefix.frames(), &path, &check, &|_| {})
            .unwrap();
    let mut verified =
        VerifiedAudio::open(File::open(&path).unwrap(), saved.size, &saved.sha256).unwrap();
    assert_eq!(verified.format.sample_rate, 16000);
    assert_eq!(verified.format.channels, 1);
    // The converter retains a filter halo, so the first segment may finish
    // just before 64,000 frames. Exercise the actual physical boundary.
    let crossing = prefix.entries().next().unwrap().frames - 1;
    let expected = source.read_frames(crossing, 2).unwrap();
    assert_eq!(verified.read_frames(crossing, 2).unwrap(), expected);
    let saved_session = storage.finalize_recording(&session.id).unwrap();
    assert_eq!(saved_session.state, "saved");
    assert_eq!(std::fs::read(manifest).unwrap(), original);
    assert!(!audio_root.join("raw-microphone-00000001.caf").exists());
    assert_eq!(
        std::fs::read(audio_root.join("raw-microphone.json")).unwrap(),
        pointer
    );
    assert!(!first.is_empty());
    // Finalization retains capture geometry as provenance and publishes one
    // canonical PCM16 WAV after retiring intermediate per-input audio.
    let (plan, known) = storage.recorded_analysis_input(&meeting.id).unwrap();
    known.unwrap().validate(&plan).unwrap();
    assert_eq!(plan.tracks.len(), 1);
    let track = &plan.tracks[0];
    assert_eq!(track.kind, "processed");
    assert_eq!(
        track.chunks[0].frames,
        saved_session.duration_us * 16000 / 1_000_000
    );
    assert!(storage.verify_asset(&track.chunks[0].asset_id).unwrap());
    let path = storage.meeting_mix_path(&meeting.id, track).unwrap();
    let mut registered = VerifiedAudio::open(
        File::open(path).unwrap(),
        track.chunks[0].size as u64,
        &track.chunks[0].hash,
    )
    .unwrap();
    assert!(!registered.is_flac());
    assert_eq!(registered.format.sample_rate, 16000);
    assert_eq!(registered.format.channels, 1);
    let pcm = registered.read_frames(0, 160).unwrap();
    assert!(pcm
        .chunks_exact(4)
        .all(|b| f32::from_le_bytes(b.try_into().unwrap()) == -0.125));
    assert!(!audio_root.join("final-flac.json").exists());
}
