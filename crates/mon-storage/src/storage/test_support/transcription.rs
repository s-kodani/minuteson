use crate::storage::*;
use mon_media::test_support::caf_fixture;
use mon_models::engine::asr::AsrConfig;
use mon_native::file_verification::Fingerprint;
use std::os::unix::fs::PermissionsExt;

pub fn pending_fixture(root: &Path, seconds: i64) -> (Storage, String, AsrConfig) {
    let storage = Storage::open(root.to_owned()).unwrap();
    let meeting = storage.create_meeting("解析結合テスト").unwrap();
    let relative = PathBuf::from("meetings").join(&meeting.id).join("audio");
    let directory = storage.managed_path(&relative).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE meetings SET source_type = 'recording', lifecycle = 'recorded' WHERE id = ?1",
            params![meeting.id],
        )
        .unwrap();
    std::fs::write(directory.join("manifest.json"), b"{\"schemaVersion\":4,\"inputDiagnosticsState\":\"unavailable\",\"state\":\"saved\",\"recordingOwnerId\":null}").unwrap();
    let manifest = storage
        .register_ready_meeting_asset(
            &meeting.id,
            &relative.join("manifest.json"),
            "application/json",
        )
        .unwrap();
    let pcm: Vec<u8> = (0..16_000 * seconds)
        .flat_map(|_| 0.25_f32.to_le_bytes())
        .collect();
    std::fs::write(
        directory.join("mic.caf"),
        caf_fixture(16_000, 1, 3, 32, 4, &pcm),
    )
    .unwrap();
    let audio = storage
        .register_ready_meeting_asset(&meeting.id, &relative.join("mic.caf"), "audio/x-caf")
        .unwrap();
    let db = storage.connection.lock().unwrap();
    db.execute("INSERT INTO recording_sessions (id, meeting_id, state, capture_mode, capture_config_json, start_operation_id, duration_us, audio_manifest_hash, created_at, updated_at) VALUES ('session', ?1, 'saved', 'system', '{}', 'start', ?3, ?2, 0, 0)", params![meeting.id, manifest.content_hash, seconds * 1_000_000]).unwrap();
    db.execute(
        "UPDATE meetings SET duration_us=?2 WHERE id=?1",
        params![meeting.id, seconds * 1_000_000],
    )
    .unwrap();
    db.execute("INSERT INTO audio_tracks (id, meeting_id, session_id, kind, format, sample_rate, channels, state, created_at, updated_at) VALUES ('track', ?1, 'session', 'mic', 'caf', 16000, 1, 'ready', 0, 0)", params![meeting.id]).unwrap();
    db.execute("INSERT INTO audio_chunks (id, meeting_id, track_id, file_asset_id, sequence, start_us, end_us, frame_count, sample_rate, channels, state, created_at) VALUES ('chunk', ?1, 'track', ?2, 0, 0, ?3, ?4, 16000, 1, 'ready', 0)", params![meeting.id, audio.id, seconds * 1_000_000, seconds * 16_000]).unwrap();
    drop(db);
    let model_path = root.join("model.bin");
    let cli_path = root.join("fake-cli");
    std::fs::write(&model_path, b"model").unwrap();
    let model_path = model_path.canonicalize().unwrap();
    let json = serde_json::json!({"model":{"multilingual":true},"params":{"model":model_path,"language":"ja","translate":false},"transcription":[{"offsets":{"from":2500,"to":3000},"text":"点検日です"}]}).to_string();
    // A protocol fixture, not a speech recognizer or a quality claim.
    std::fs::write(
        &cli_path,
        crate::storage::test_support::worker_script(
            "--output-file",
            &format!("printf '%s' '{json}' > \"$worker_file.json\""),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&cli_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = AsrConfig {
        backend: None,
        executable: Fingerprint::capture(&cli_path, &crate::storage::test_support::never_cancelled)
            .unwrap(),
        model: Fingerprint::capture(&model_path, &crate::storage::test_support::never_cancelled)
            .unwrap(),
        vad_model: None,
        vad_options: None,
        threads: 1,
        use_gpu: false,
    };
    (storage, meeting.id, config)
}
