//! Rows of `app_settings` as versions of the app saved them. Every one must stay
//! readable, and a damaged one must be refused with the same message.
use super::*;

/// One row, saved with the hash of its text unless `hash` replaces it.
fn put(storage: &Storage, key: &str, json: &str, version: i64, hash: Option<&str>) {
    let hash = hash.map_or_else(
        || mon_core::hash::sha256_hex(json.as_bytes()),
        str::to_owned,
    );
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES(?1,?2,?3,?4,1)",
            params![key, json, hash, version],
        )
        .unwrap();
}

/// JSON text that is longer than `limit` and still the same value.
fn padded(json: &str, limit: usize) -> String {
    format!("{json}{}", " ".repeat(limit))
}

#[test]
fn saved_settings_of_every_kind_are_read() {
    let directory = tempfile::tempdir().unwrap();
    let storage = Storage::open(directory.path().into()).unwrap();
    let engine =
        r#"{"executablePath":"","modelPath":"","vadModelPath":null,"threads":3,"useGpu":false}"#;
    put(
        &storage,
        "whisper_profiles",
        &format!(r#"{{"standard":{engine},"highAccuracy":{engine}}}"#),
        2,
        None,
    );
    put(
        &storage,
        "ui_preferences",
        r#"{"schemaVersion":1,"theme":"dark","colorTheme":"purple"}"#,
        3,
        None,
    );
    put(
        &storage,
        "capture_microphone",
        r#"{"schemaVersion":1,"microphoneUid":"usb-1"}"#,
        4,
        None,
    );
    let speakers = r#"{"executablePath":"","segmentationModelPath":"","embeddingModelPath":"","runtimeLibraryPaths":[],"threads":2,"clusterThresholdMilli":900,"windowShiftMilli":100,"minDurationOnMs":300,"minDurationOffMs":500}"#;
    let nemo = speakers.replace("500}", r#"500,"backend":"nemo-speech-diarization"}"#);
    put(
        &storage,
        "diarization_profiles",
        &format!(r#"{{"standard":{speakers},"highAccuracy":{nemo}}}"#),
        5,
        None,
    );
    let minutes = r#"{"executablePath":"","modelPath":"","threads":2,"contextTokens":8192,"predictionTokens":2048,"gpuLayers":0,"seed":1,"promptBudget":5400}"#;
    put(
        &storage,
        "llama_profiles",
        &format!(r#"{{"standard":{minutes},"highAccuracy":{minutes}}}"#),
        6,
        None,
    );
    put(
        &storage,
        "speaker_completion",
        r#"{"similarityThresholdMilli":650,"marginThresholdMilli":90}"#,
        7,
        None,
    );
    put(
        &storage,
        "voice_matching",
        r#"{"similarityThresholdMilli":750,"marginThresholdMilli":80}"#,
        8,
        None,
    );
    put(
        &storage,
        "minutes_prompt_preferences",
        r#"{"schemaVersion":1,"extractPrompt":"表にまとめる","citations":false}"#,
        9,
        None,
    );
    put(
        &storage,
        "model_download_guidance",
        r#"{"pending":true}"#,
        1,
        None,
    );

    let analysis = storage.analysis_preferences().unwrap();
    assert_eq!(
        (
            analysis.payload.high_accuracy.threads,
            analysis.lock_version
        ),
        (3, 2)
    );
    let ui = storage.ui_preferences().unwrap();
    assert_eq!(ui.lock_version, 3);
    assert_eq!(
        serde_json::to_value(ui.payload).unwrap(),
        serde_json::json!({"schemaVersion":1,"theme":"dark","colorTheme":"purple"})
    );
    assert_eq!(
        storage.selected_microphone_uid().unwrap().as_deref(),
        Some("usb-1")
    );
    let diarization = storage.diarization_preferences().unwrap();
    assert_eq!(diarization.lock_version, 5);
    assert_eq!(diarization.payload.standard.backend, None);
    assert_eq!(
        diarization.payload.high_accuracy.backend.as_deref(),
        Some("nemo-speech-diarization")
    );
    let minutes = storage.minutes_preferences().unwrap();
    assert_eq!(
        (minutes.payload.standard.threads, minutes.lock_version),
        (2, 6)
    );
    let completion = storage.speaker_completion_preferences().unwrap();
    assert_eq!(
        (
            completion.payload.similarity_threshold_milli,
            completion.lock_version
        ),
        (650, 7)
    );
    let voice = storage.voice_matching_preferences().unwrap();
    assert_eq!(
        (voice.payload.similarity_threshold_milli, voice.lock_version),
        (750, 8)
    );
    let prompt = storage.minutes_prompt_preferences().unwrap();
    assert_eq!(prompt.payload.extract_prompt, "表にまとめる");
    assert_eq!((prompt.payload.citations, prompt.lock_version), (false, 9));
    assert!(storage.model_download_guidance().unwrap().pending);
}

#[test]
fn damaged_settings_are_refused_with_the_message_of_that_setting() {
    let directory = tempfile::tempdir().unwrap();
    let storage = Storage::open(directory.path().into()).unwrap();
    let wrong = "0".repeat(64);
    let beyond = 9_007_199_254_740_992;
    type Read = fn(&Storage) -> Result<(), String>;
    let cases: [(&str, Read, Option<usize>, &str, &str); 9] = [
        (
            "whisper_profiles",
            |s| s.analysis_preferences().map(drop),
            None,
            "保存済み解析設定の内容が変更されています",
            "",
        ),
        (
            "ui_preferences",
            |s| s.ui_preferences().map(drop),
            Some(4096),
            "保存済み表示設定の内容が変更されています",
            "表示設定が容量上限を超えています",
        ),
        (
            "capture_microphone",
            |s| s.selected_microphone_uid().map(drop),
            Some(4096),
            "前回のマイク設定の整合性を確認できません",
            "前回のマイク設定が容量上限を超えています",
        ),
        (
            "diarization_profiles",
            |s| s.diarization_preferences().map(drop),
            Some(192 * 1024),
            "話者分離設定の容量・内容ハッシュが不正です",
            "話者分離設定の容量・内容ハッシュが不正です",
        ),
        (
            "llama_profiles",
            |s| s.minutes_preferences().map(drop),
            Some(32 * 1024),
            "議事録設定の容量・内容ハッシュが不正です",
            "議事録設定の容量・内容ハッシュが不正です",
        ),
        (
            "speaker_completion",
            |s| s.speaker_completion_preferences().map(drop),
            None,
            "保存済み未検出発言の話者補完設定の内容が変更されています",
            "",
        ),
        (
            "voice_matching",
            |s| s.voice_matching_preferences().map(drop),
            None,
            "保存済み声の自動適用設定の内容が変更されています",
            "",
        ),
        (
            "minutes_prompt_preferences",
            |s| s.minutes_prompt_preferences().map(drop),
            Some(262_144),
            "保存済み議事録プロンプト設定の版・内容が不正です",
            "議事録プロンプト設定の容量が不正です",
        ),
        (
            "model_download_guidance",
            |s| s.model_download_guidance().map(drop),
            Some(128),
            "初回モデル案内の保存状態を確認できません",
            "初回モデル案内の保存状態を確認できません",
        ),
    ];
    for (key, read, limit, altered, too_long) in cases {
        put(&storage, key, "{}", 1, Some(&wrong));
        assert_eq!(read(&storage).unwrap_err(), altered, "{key}");
        if let Some(limit) = limit {
            put(&storage, key, &padded("{}", limit), 1, None);
            assert_eq!(read(&storage).unwrap_err(), too_long, "{key}");
        }
    }
    for (key, json, message) in [
        (
            "ui_preferences",
            r#"{"schemaVersion":1,"theme":"dark","colorTheme":"purple"}"#,
            "表示設定の版番号が不正です",
        ),
        (
            "capture_microphone",
            r#"{"schemaVersion":1,"microphoneUid":"usb-1"}"#,
            "前回のマイク設定の整合性を確認できません",
        ),
        (
            "minutes_prompt_preferences",
            r#"{"schemaVersion":1,"extractPrompt":"a","citations":true}"#,
            "保存済み議事録プロンプト設定の版・内容が不正です",
        ),
    ] {
        put(&storage, key, json, beyond, None);
        let read = match key {
            "ui_preferences" => storage.ui_preferences().map(drop),
            "capture_microphone" => storage.selected_microphone_uid().map(drop),
            _ => storage.minutes_prompt_preferences().map(drop),
        };
        assert_eq!(read.unwrap_err(), message, "{key}");
    }
}
