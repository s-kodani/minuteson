use super::*;
use mon_test_worker::Step;
use serde_json::json;

fn ready() -> serde_json::Value {
    json!({"schemaVersion":1,"engine":"sherpa-onnx","engineVersion":"1.13.8","sampleRate":16000,
        "firstFrame":16000,"endFrame":64000,"dimension":3,"status":"ready","reason":null,
        "vectorBits":["3e800000","80000000","3f800000"]})
}
fn checked(value: &serde_json::Value) -> Result<Output, String> {
    parse(&serde_json::to_vec(value).unwrap(), 16000, 64000)
}

#[test]
fn saved_feature_protocol_preserves_bits_and_unavailable_evidence() {
    let output = checked(&ready()).unwrap();
    let vector = output.vector(16000, 64000).unwrap().unwrap();
    assert_eq!(
        vector.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        vec![0x3e800000, 0x80000000, 0x3f800000]
    );
    let restored: Output = serde_json::from_slice(&serde_json::to_vec(&output).unwrap()).unwrap();
    assert_eq!(restored, output);
    assert!(output.vector(0, 48000).is_err());
    for reason in [
        "insufficient_audio",
        "non_finite_embedding",
        "zero_embedding",
    ] {
        let mut value = ready();
        value["status"] = json!("unavailable");
        value["reason"] = json!(reason);
        value["vectorBits"] = serde_json::Value::Null;
        assert!(checked(&value)
            .unwrap()
            .vector(16000, 64000)
            .unwrap()
            .is_none());
    }
}

#[test]
fn saved_feature_protocol_rejects_wrong_windows_engine_dimensions_status_and_values() {
    for (key, mutation) in [
        ("schemaVersion", json!(2)),
        ("engine", json!("other")),
        ("engineVersion", json!("1.13.9")),
        ("sampleRate", json!(48000)),
        ("firstFrame", json!(0)),
        ("endFrame", json!(64001)),
        ("dimension", json!(0)),
        ("dimension", json!(4097)),
        ("dimension", json!(2)),
        ("status", json!("invented")),
        ("status", json!("unavailable")),
        ("reason", json!("zero_embedding")),
        ("vectorBits", json!(null)),
        ("vectorBits", json!(["3e800000", "00000000", "7f800000"])),
        ("vectorBits", json!(["3e800000", "00000000", "7fc00000"])),
        ("vectorBits", json!(["00000000", "80000000", "00000000"])),
        ("vectorBits", json!(["3E800000", "00000000", "3f800000"])),
        ("vectorBits", json!(["+e800000", "00000000", "3f800000"])),
        ("vectorBits", json!(["3e80000", "00000000", "3f800000"])),
        ("extra", json!(true)),
    ] {
        let mut value = ready();
        value[key] = mutation;
        assert!(checked(&value).is_err(), "{key}: {value}");
    }
}

#[test]
fn feature_protocol_refuses_duplicate_missing_and_multiple_json_results() {
    let bytes = serde_json::to_vec(&ready()).unwrap();
    let duplicate = String::from_utf8(bytes.clone())
        .unwrap()
        .replacen("{", "{\"dimension\":3,", 1);
    assert!(parse(duplicate.as_bytes(), 16000, 64000).is_err());
    assert!(parse(&[bytes.clone(), bytes].concat(), 16000, 64000).is_err());
    assert!(parse(&vec![b' '; MAX_OUTPUT as usize + 1], 16000, 64000).is_err());
    for key in [
        "schemaVersion",
        "engine",
        "engineVersion",
        "sampleRate",
        "firstFrame",
        "endFrame",
        "dimension",
        "status",
        "reason",
        "vectorBits",
    ] {
        let mut value = ready();
        value.as_object_mut().unwrap().remove(key);
        assert!(checked(&value).is_err());
    }
}

#[test]
fn log_ownership_rejects_alias_replacement_and_excess_even_after_native_exit() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path().canonicalize().unwrap();
    let path = directory.join("result");
    let mut output = Log::create(path.clone(), 4).unwrap();
    std::fs::write(&path, b"1234").unwrap();
    assert_eq!(output.bytes().unwrap(), b"1234");
    std::fs::write(&path, b"12345").unwrap();
    assert!(output.bytes().is_err());
    let replacement = directory.join("replacement");
    std::fs::write(&replacement, b"1").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert!(output.bytes().is_err());
}

#[test]
fn extractor_conditions_require_exact_runtime_membership_and_preserve_legacy_engine_json() {
    let proof = |name: &str| Fingerprint {
        path: std::env::temp_dir().join(name),
        size: 1,
        sha256: "a".repeat(64),
    };
    let engine = SherpaConfig {
        executable: None,
        segmentation_model: proof("segmentation"),
        embedding_model: proof("embedding"),
        runtime_libraries: vec![proof("libsherpa-onnx-c-api.dylib")],
        threads: 1,
        cluster_threshold_milli: 500,
        window_shift_milli: 500,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
        backend: None,
    };
    let original = serde_json::to_vec(&engine).unwrap();
    let config = ExtractorConfig {
        library_index: 0,
        helper: None,
        library: engine.runtime_libraries[0].clone(),
    };
    config.validate(&engine).unwrap();
    // 以前の版が記録した専用ヘルパーは、読み戻すだけで照合しない。
    ExtractorConfig {
        helper: Some(proof("removed-helper")),
        ..config.clone()
    }
    .validate(&engine)
    .unwrap();
    assert!(ExtractorConfig {
        library: proof("other-runtime"),
        ..config.clone()
    }
    .validate(&engine)
    .is_err());
    for change in ["sha", "size", "path"] {
        let mut library = engine.runtime_libraries[0].clone();
        match change {
            "sha" => library.sha256 = "A".repeat(64),
            "size" => library.size = 0,
            _ => library.path = "relative-library".into(),
        }
        let mut changed = engine.clone();
        changed.runtime_libraries[0] = library.clone();
        let invalid = ExtractorConfig {
            library,
            ..config.clone()
        };
        assert!(invalid.validate(&changed).is_err(), "{change}");
    }
    let mut duplicates = engine.clone();
    duplicates.runtime_libraries.push(config.library.clone());
    assert!(config.validate(&duplicates).is_err());
    // Equal bytes in a different declared slot do not make the selection ambiguous.
    let mut aliases = engine.clone();
    aliases
        .runtime_libraries
        .push(proof("same-bytes-other-runtime.dylib"));
    config.validate(&aliases).unwrap();
    let mut wrong_slot = config.clone();
    wrong_slot.library_index = 1;
    assert!(wrong_slot.validate(&aliases).is_err());
    assert_eq!(serde_json::to_vec(&engine).unwrap(), original);
}

#[test]
fn unavailable_protocol_cannot_hide_vectors_or_unknown_reasons() {
    let mut value = ready();
    value["status"] = json!("unavailable");
    value["reason"] = json!("insufficient_audio");
    assert!(checked(&value).is_err());
    value["vectorBits"] = json!(null);
    value["reason"] = json!("invented");
    assert!(checked(&value).is_err());
    value["reason"] = json!(null);
    assert!(checked(&value).is_err());
    for (first, end) in [(0, 0), (1, 0), (0, 480001)] {
        value["firstFrame"] = json!(first);
        value["endFrame"] = json!(end);
        value["reason"] = json!("insufficient_audio");
        assert!(parse(&serde_json::to_vec(&value).unwrap(), first, end).is_err());
    }
}

fn write_wave(path: &Path) {
    let frames = 80000_u32;
    let data = frames * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(data + 36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&16000_u32.to_le_bytes());
    bytes.extend_from_slice(&32000_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for _ in 0..frames {
        bytes.extend_from_slice(&8192_i16.to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

/// 特徴量を返すワーカーを、模擬の実行ファイルに置き換えた固定条件。
struct Fixture {
    directory: tempfile::TempDir,
    engine: SherpaConfig,
    config: ExtractorConfig,
    wave: Fingerprint,
}
impl Fixture {
    fn new(steps: &[Step]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let library = root.join(if cfg!(windows) {
            "sherpa-onnx-c-api.dll"
        } else {
            "libsherpa-onnx-c-api.dylib"
        });
        std::fs::write(&library, b"library fixture").unwrap();
        let model = root.join("model.bin");
        std::fs::write(&model, b"model fixture").unwrap();
        let wave = root.join("run.wav");
        write_wave(&wave);
        let program = crate::test_support::fake_worker(&root, "feature-worker", "--wave", steps);
        let proof = |path: &Path| {
            Fingerprint::capture(path, &crate::test_support::never_cancelled).unwrap()
        };
        let engine = SherpaConfig {
            executable: None,
            segmentation_model: proof(&model),
            embedding_model: proof(&model),
            runtime_libraries: vec![proof(&library)],
            threads: 1,
            cluster_threshold_milli: 500,
            window_shift_milli: 500,
            min_duration_on_ms: 0,
            min_duration_off_ms: 0,
            backend: None,
        };
        let mut config = ExtractorConfig::capture(&engine).unwrap();
        config.helper = Some(proof(&program));
        Self {
            engine,
            config,
            wave: proof(&wave),
            directory,
        }
    }
    fn root(&self) -> std::path::PathBuf {
        self.directory.path().canonicalize().unwrap()
    }
    fn run(
        &self,
        timeout: Duration,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<Output>, String> {
        let job = self.root().join("job");
        std::fs::create_dir(&job).unwrap();
        run(
            &self.config,
            &self.engine,
            &self.wave,
            16000,
            64000,
            &job,
            timeout,
            cancelled,
        )
    }
}

fn answer() -> Step {
    Step::Stdout {
        text: ready().to_string(),
    }
}

#[test]
fn feature_child_returns_vectors_and_stops_on_timeout_overflow_and_failure() {
    let long = Duration::from_secs(30);
    let never = crate::test_support::never_cancelled;
    let output = Fixture::new(&[answer()])
        .run(long, &never)
        .unwrap()
        .unwrap();
    assert!(output.vector(16000, 64000).unwrap().is_some());
    let error = Fixture::new(&[Step::Exit { code: 42 }])
        .run(long, &never)
        .unwrap_err();
    assert!(error.contains("失敗"), "{error}");
    let error = Fixture::new(&[Step::Hang])
        .run(Duration::from_millis(200), &never)
        .unwrap_err();
    assert!(error.contains("制限時間"), "{error}");
    for stderr in [false, true] {
        let count = if stderr { MAX_LOG } else { MAX_OUTPUT } + 1;
        let error = Fixture::new(&[Step::Zeros { count, stderr }, Step::Hang])
            .run(long, &never)
            .unwrap_err();
        assert!(error.contains("上限"), "{error}");
    }
}

#[test]
fn cancelled_feature_child_publishes_nothing() {
    let fixture = Fixture::new(&[
        Step::WritePid {
            path: "{unit_dir}/started".into(),
        },
        Step::Hang,
    ]);
    let started = fixture.root().join("started");
    assert!(fixture
        .run(Duration::from_secs(30), &|| started.is_file())
        .unwrap()
        .is_none());
}

#[test]
fn changed_feature_inputs_are_rejected_before_the_child_starts() {
    for role in ["model", "wave", "runtime"] {
        let fixture = Fixture::new(&[answer()]);
        let path = match role {
            "model" => &fixture.engine.embedding_model.path,
            "wave" => &fixture.wave.path,
            _ => &fixture.config.library.path,
        };
        std::fs::write(path, "other").unwrap();
        assert!(
            fixture
                .run(
                    Duration::from_secs(30),
                    &crate::test_support::never_cancelled
                )
                .is_err(),
            "{role}"
        );
        assert!(!fixture.root().join("job/embedding.stdout.json").exists());
    }
}
