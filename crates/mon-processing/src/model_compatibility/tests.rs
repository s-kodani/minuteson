use super::*;
use crate::local_engine::Fingerprint;
use mon_models::package::{PackageFile, PackageManifest, Target};
use mon_test_worker::Step;
use std::time::Duration;

const SHERPA_C_API: &str = if cfg!(windows) {
    "sherpa-onnx-c-api.dll"
} else {
    "libsherpa-onnx-c-api.dylib"
};

/// What the fake diarization engine prints for the check's fixed conditions. The
/// header names only the two placed model files.
fn sherpa_output(package: &Path) -> String {
    let proof = |name: &str| Fingerprint {
        path: package.join(name),
        size: 1,
        sha256: "0".repeat(64),
    };
    let config = crate::diarization::sherpa::SherpaConfig {
        executable: Some(proof("seg.onnx")),
        segmentation_model: proof("seg.onnx"),
        embedding_model: proof("embed.onnx"),
        runtime_libraries: vec![],
        threads: mon_models::compatibility::CHECK_THREADS,
        cluster_threshold_milli: 500,
        window_shift_milli: 500,
        min_duration_on_ms: 300,
        min_duration_off_ms: 500,
        backend: None,
    };
    format!("{}\nStarted\n", config.expected_header(None))
}

struct Fixture {
    storage: Storage,
    record: PlacementRecord,
    models: std::path::PathBuf,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    source: tempfile::TempDir,
    app_data: tempfile::TempDir,
    meetings: tempfile::TempDir,
}
fn fixture(engine: Engine, script: Option<&[Step]>) -> Fixture {
    let source = tempfile::tempdir().unwrap();
    let app_data = tempfile::tempdir().unwrap();
    let meetings = tempfile::tempdir().unwrap();
    let storage = Storage::open(meetings.path().into()).unwrap();
    storage.create_meeting("keep existing meeting").unwrap();
    let package = uuid::Uuid::new_v4().to_string();
    let models = app_data.path().canonicalize().unwrap().join("models");
    let roles = match engine {
        Engine::Whisper => vec![("model.bin", Role::Asr)],
        Engine::Asr => vec![
            ("model.bin", Role::Asr),
            ("vad.bin", Role::Vad),
            ("decoder.bin", Role::AsrAsset),
            ("joiner.bin", Role::AsrAsset),
            ("tokens.txt", Role::AsrAsset),
            ("recognizer.bin", Role::RuntimeLibrary),
        ],
        Engine::Llama => vec![("model.bin", Role::Llm)],
        Engine::Sherpa => vec![
            ("seg.onnx", Role::Segmentation),
            ("embed.onnx", Role::SpeakerEmbedding),
            (SHERPA_C_API, Role::RuntimeLibrary),
        ],
    };
    for (name, _) in &roles {
        std::fs::write(
            source.path().join(name),
            b"synthetic model bytes; not a real model",
        )
        .unwrap();
    }
    let native = match engine {
        Engine::Whisper | Engine::Asr => vec![Step::WriteFile {
            path: "{arg:--output-file}.json".into(),
            text: "{\"model\":{\"multilingual\":true},\"params\":{\"model\":\"{json_arg:--model}\",\"language\":\"ja\",\"translate\":false},\"transcription\":[]}".into(),
        }],
        Engine::Llama => vec![Step::Stdout {
            text: "{\"ok\":true}".into(),
        }],
        Engine::Sherpa => vec![Step::Stdout {
            text: sherpa_output(&models.join(&package)),
        }],
    };
    let path_option = match engine {
        Engine::Whisper | Engine::Asr => "--output-file",
        Engine::Llama => "--file",
        Engine::Sherpa => "wave",
    };
    let mut body = vec![
        Step::RecordArgs {
            path: "{unit_dir}/args.log".into(),
        },
        Step::WriteEnvironment {
            path: "{unit_dir}/env.log".into(),
        },
        Step::AppendFile {
            path: "{unit_dir}/executed.marker".into(),
            text: "ran\n".into(),
        },
    ];
    body.extend_from_slice(script.unwrap_or(&native));
    let engine_cli =
        crate::test_support::fake_worker(source.path(), "engine-cli", path_option, &body);
    let mut files = vec![PackageFile {
        relative_path: engine_cli
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        role: Role::Executable,
        expected_size: None,
        expected_hash: None,
    }];
    files.extend(roles.into_iter().map(|(name, role)| PackageFile {
        relative_path: name.into(),
        role,
        expected_size: None,
        expected_hash: None,
    }));
    let backend = (engine == Engine::Asr).then(|| mon_contracts::BackendManifest {
        id: mon_models::manifest::TRANSDUCER.into(),
        files: [
            ("decoder", "decoder.bin"),
            ("joiner", "joiner.bin"),
            ("library", "recognizer.bin"),
            ("tokens", "tokens.txt"),
        ]
        .into_iter()
        .map(|(slot, file)| (slot.into(), file.into()))
        .collect(),
    });
    let manifest = PackageManifest {
        backend,
        schema_version: 1,
        engine,
        engine_version: "fixture declaration".into(),
        model_name: "fixture".into(),
        model_version: "1".into(),
        quantization: None,
        license_ref: "fixture only".into(),
        target: Target::current().unwrap(),
        files,
    };
    std::fs::write(
        source.path().join("mon-model.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let report =
        mon_models::package::inspect(source.path(), &crate::test_support::never_cancelled).unwrap();
    mon_storage::model_placement::place(
        &storage,
        &models,
        source.path(),
        &package,
        &report.review_hash,
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    // The package keeps only the files its manifest lists, so the steps follow the executable.
    mon_test_worker::copy_steps(
        &engine_cli,
        &models.join(&package).join(engine_cli.file_name().unwrap()),
    );
    let record = storage
        .model_package_for_check(&package, &report.review_hash)
        .unwrap();
    Fixture {
        source,
        app_data,
        meetings,
        storage,
        record,
        models,
    }
}
fn trial(f: &Fixture, operation: &str) -> CheckSummary {
    check(
        &f.storage,
        &f.models,
        operation,
        &f.record.package_id,
        &f.record.review_hash,
        &crate::test_support::never_cancelled,
    )
    .unwrap()
}
fn directory(f: &Fixture, operation: &str) -> std::path::PathBuf {
    f.app_data
        .path()
        .canonicalize()
        .unwrap()
        .join("model-checks")
        .join(operation)
}
fn pid_gone(path: &Path) {
    let pid = std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(
        !mon_native::test_support::process_exists(pid),
        "native trial must have stopped before completion"
    );
}

#[test]
fn compatibility_three_adapters_preserve_data_store_exact_cpu_evidence_and_repeat_without_execution(
) {
    for engine in [Engine::Whisper, Engine::Sherpa, Engine::Llama] {
        let f = fixture(engine, None);
        let meetings = f.storage.list_meetings().unwrap();
        let settings = f.storage.analysis_preferences().unwrap();
        let operation = uuid::Uuid::new_v4().to_string();
        assert_eq!(trial(&f, &operation).state, CheckState::Succeeded);
        let (summary, report) = f.storage.model_check_record(&operation).unwrap().unwrap();
        assert_eq!(summary.review_hash, f.record.review_hash);
        let report = report.unwrap();
        report.validate(&f.record).unwrap();
        assert_eq!(report.settings, super::settings(engine));
        assert_eq!(
            report
                .artifacts
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            artifact_names(engine)
        );
        let catalog = f.storage.list_model_placements().unwrap().remove(0);
        assert!(catalog.placement_recorded && !catalog.ready);
        assert_eq!(catalog.compatibility.unwrap().state, CheckState::Succeeded);
        assert_eq!(
            std::fs::read_to_string(directory(&f, &operation).join("executed.marker")).unwrap(),
            "ran\n"
        );
        assert_eq!(trial(&f, &operation), summary);
        assert_eq!(
            std::fs::read_dir(f.app_data.path().join("model-checks"))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_to_string(directory(&f, &operation).join("executed.marker")).unwrap(),
            "ran\n"
        );
        let env = std::fs::read_to_string(directory(&f, &operation).join("env.log")).unwrap();
        assert!(
            !env.contains("HF_TOKEN=")
                && !env.contains("LLAMA_ARG_")
                && !env.contains("DYLD_INSERT_LIBRARIES=")
        );
        assert_eq!(f.storage.list_meetings().unwrap(), meetings);
        assert_eq!(
            f.storage.analysis_preferences().unwrap().payload,
            settings.payload
        );
        for file in &f.record.files {
            assert_eq!(
                std::fs::read(f.source.path().join(&file.relative_path)).unwrap(),
                std::fs::read(
                    f.models
                        .join(&f.record.package_id)
                        .join(&file.relative_path)
                )
                .unwrap()
            );
        }
        drop(f.storage);
        let reopened = Storage::open(f.meetings.path().into()).unwrap();
        assert_eq!(
            reopened
                .model_check_record(&operation)
                .unwrap()
                .unwrap()
                .0
                .state,
            CheckState::Succeeded
        );
        assert_eq!(
            reopened
                .list_model_placements()
                .unwrap()
                .remove(0)
                .compatibility
                .unwrap()
                .state,
            CheckState::Succeeded
        );
    }
}

/// A fake resident worker of one engine, admitted as the installed runtime. It
/// records each request's kind in the request's folder and writes the answer.
fn resident_worker(
    f: &Fixture,
    worker: &str,
    answer: Vec<Step>,
) -> crate::local_engine::resident::test_support::Admission {
    use mon_test_worker::Rule;
    let bytes = mon_test_worker::executable_bytes();
    let snapshot = crate::local_engine::resident::Snapshot {
        protocol: 1,
        engine: worker.into(),
        name: format!(
            "{}{}",
            mon_models::engine::asr::worker_binary(worker)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("mon-{worker}-worker")),
            std::env::consts::EXE_SUFFIX
        ),
        bytes: bytes.len() as u64,
        sha256: mon_core::hash::sha256_hex(&bytes),
        gpu: None,
        continuous_vad: false,
        whisper_whole_input: None,
        windows_continuous_vad_libraries: None,
        libraries: Default::default(),
    };
    let installed = f
        .storage
        .root()
        .join("inference-runtimes")
        .join(&snapshot.sha256);
    std::fs::create_dir_all(&installed).unwrap();
    let reply = |op: &str| Step::Reply {
        json: serde_json::json!({"protocol":1,"id":"{request:id}","op":op,"message":"canonical_pcm_range_v1"}),
    };
    let rule = |op: &str, steps| Rule {
        op: op.into(),
        steps,
    };
    let mut infer = vec![Step::AppendFile {
        path: "{request:directory}/resident.log".into(),
        text: "{request:kind}\n".into(),
    }];
    infer.extend(answer);
    infer.push(reply("done"));
    mon_test_worker::install_at(
        &installed.join(&snapshot.name),
        &[Step::JsonLines {
            rules: vec![
                rule("shutdown", vec![Step::Exit { code: 0 }]),
                rule("infer", infer),
                rule("*", vec![reply("ready")]),
            ],
        }],
    );
    crate::local_engine::resident::test_support::Admission::enter(snapshot)
}

#[test]
fn compatibility_runs_on_the_resident_worker_that_meeting_jobs_use() {
    use mon_test_worker::Condition;
    let whisper = vec![Step::WriteFile {
        path: "{request_arg:--output-file}.json".into(),
        text: "{\"model\":{\"multilingual\":true},\"params\":{\"model\":\"{json_request_arg:--model}\",\"language\":\"ja\",\"translate\":false},\"transcription\":[]}".into(),
    }];
    let asr = vec![Step::WriteFile {
        path: "{request_arg:--output}".into(),
        text: format!(
            "{{\"schemaVersion\":1,\"backendId\":\"{}\",\"models\":{{\"model\":\"{{json_request_arg:--model}}\",\"decoder\":\"{{json_request_arg:--decoder}}\",\"joiner\":\"{{json_request_arg:--joiner}}\",\"library\":\"{{json_request_arg:--library}}\",\"tokens\":\"{{json_request_arg:--tokens}}\"}},\"durationUs\":10000000,\"segments\":[],\"tokens\":[]}}",
            mon_models::manifest::TRANSDUCER
        ),
    }];
    // The llama worker first estimates memory, then generates.
    let estimate = serde_json::json!({"schemaVersion":1,"contextTokens":2048,"gpuLayers":0,"devices":[{"type":"host","name":"CPU","sharedMemory":false,"total":34359738368_u64,"free":17179869184_u64,"modelBytes":1048576,"contextBytes":1048576,"computeBytes":1048576}]});
    let llama = vec![Step::If {
        condition: Condition::RequestArgEquals {
            option: "--log-verbosity".into(),
            value: "1".into(),
        },
        then: vec![Step::WriteFile {
            path: "{request:directory}/{request:stdout}".into(),
            text: estimate.to_string(),
        }],
        otherwise: vec![Step::AppendFile {
            path: "{request:directory}/{request:stdout}".into(),
            text: "{\"ok\":true}".into(),
        }],
    }];
    for (engine, worker, answer) in [
        (Engine::Whisper, "whisper", whisper),
        (Engine::Asr, "asr-transducer", asr),
        (Engine::Llama, "llama", llama),
        // Its answer names the placed package, so it is made with the fixture.
        (Engine::Sherpa, "sherpa", vec![]),
    ] {
        let f = fixture(engine, None);
        let answer = if engine == Engine::Sherpa {
            vec![Step::AppendFile {
                path: "{request:directory}/{request:stdout}".into(),
                text: sherpa_output(&f.models.join(&f.record.package_id)),
            }]
        } else {
            answer
        };
        let _admission = resident_worker(&f, worker, answer);
        let operation = uuid::Uuid::new_v4().to_string();
        let summary = trial(&f, &operation);
        assert_eq!(summary.state, CheckState::Succeeded, "{summary:?}");
        let unit = directory(&f, &operation);
        assert!(
            !unit.join("executed.marker").exists(),
            "{worker}: the package executable must not run"
        );
        assert_eq!(
            std::fs::read_to_string(unit.join("resident.log")).unwrap(),
            format!("{worker}\n")
        );
        // The saved conditions and evidence names do not change with the route,
        // so records made before this route stay valid.
        verify_success(
            &f.storage,
            &f.models,
            &operation,
            &f.record.package_id,
            &f.record.review_hash,
            &crate::test_support::never_cancelled,
        )
        .unwrap();
    }
}

#[test]
fn compatibility_failure_and_new_explicit_retry_keep_completed_history_fixed() {
    let f = fixture(
        Engine::Llama,
        Some(&[
            Step::ExitUnlessExists {
                path: "{unit_dir}/../permit".into(),
                code: 7,
            },
            Step::Stdout {
                text: "{\"ok\":true}".into(),
            },
        ]),
    );
    let first = uuid::Uuid::new_v4().to_string();
    assert_eq!(trial(&f, &first).state, CheckState::Failed);
    assert!(f
        .storage
        .model_check_record(&first)
        .unwrap()
        .unwrap()
        .0
        .error_message
        .is_some());
    assert!(check(
        &f.storage,
        &f.models,
        &first,
        &f.record.package_id,
        &f.record.review_hash,
        &crate::test_support::never_cancelled
    )
    .is_err());
    std::fs::write(
        f.app_data.path().join("model-checks/permit"),
        b"explicit test fixture toggle",
    )
    .unwrap();
    let second = uuid::Uuid::new_v4().to_string();
    assert_eq!(trial(&f, &second).state, CheckState::Succeeded);
    assert!(f
        .storage
        .model_check_record(&first)
        .unwrap_err()
        .contains("古い"));
    assert!(directory(&f, &first).join("stderr.log").exists());
    drop(f.storage);
    let db = rusqlite::Connection::open(f.meetings.path().join("meetings.sqlite3")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT state FROM model_compatibility_checks WHERE id=?1",
            [&first],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "failed"
    );
    assert!(db
        .execute(
            "UPDATE model_compatibility_checks SET error_message='rewritten' WHERE id=?1",
            [&first]
        )
        .is_err());
}

#[test]
fn compatibility_cancel_waits_for_the_actual_native_child_and_retains_partial_logs() {
    let f = fixture(
        Engine::Llama,
        Some(&[
            Step::WritePid {
                path: "{unit_dir}/pid".into(),
            },
            Step::SleepMs { millis: 10_000 },
        ]),
    );
    let operation = uuid::Uuid::new_v4().to_string();
    let path = directory(&f, &operation);
    let result = check(
        &f.storage,
        &f.models,
        &operation,
        &f.record.package_id,
        &f.record.review_hash,
        &|| path.join("pid").exists(),
    )
    .unwrap();
    assert_eq!(result.state, CheckState::Cancelled);
    pid_gone(&path.join("pid"));
    assert!(path.join("stderr.log").exists());
    assert!(f
        .storage
        .model_check_record(&operation)
        .unwrap()
        .unwrap()
        .1
        .is_none());
    assert!(
        f.storage
            .list_model_placements()
            .unwrap()
            .remove(0)
            .placement_recorded
    );
}

#[test]
fn only_the_minutes_check_may_wait_longer_than_two_minutes() {
    assert_eq!(probe::limit(Engine::Llama), Duration::from_secs(300));
    for engine in [Engine::Whisper, Engine::Asr, Engine::Sherpa] {
        assert_eq!(probe::limit(engine), Duration::from_secs(120));
    }
}

#[test]
fn compatibility_timeout_is_failed_not_success_and_native_child_is_reaped() {
    let f = fixture(
        Engine::Llama,
        Some(&[
            Step::WritePid {
                path: "{unit_dir}/pid".into(),
            },
            Step::SleepMs { millis: 10_000 },
        ]),
    );
    let operation = uuid::Uuid::new_v4().to_string();
    let summary = probe::check(
        &f.storage,
        &f.models,
        &operation,
        &f.record.package_id,
        &f.record.review_hash,
        // Give the shell time to record its PID under parallel macOS test load.
        // The ten-second fixture still outlasts this deadline.
        Duration::from_secs(5),
        &crate::test_support::never_cancelled,
    )
    .unwrap();
    assert_eq!(summary.state, CheckState::Failed);
    let message = summary.error_message.unwrap();
    assert!(message.contains("minutes_generation_stalled"));
    // A check has no analysis results to keep.
    assert!(message.starts_with("議事録モデルの動作確認が"));
    assert!(!message.contains("完了済みの解析結果"));
    pid_gone(&directory(&f, &operation).join("pid"));
}

#[test]
fn compatibility_preflight_rejects_missing_changed_models_and_foreign_trial_directories_without_execution(
) {
    for collision in [false, true] {
        let f = fixture(Engine::Llama, None);
        let operation = uuid::Uuid::new_v4().to_string();
        if collision {
            let path = directory(&f, &operation);
            std::fs::create_dir_all(&path).unwrap();
            mon_native::test_support::set_private(path.parent().unwrap(), 0o700);
            std::fs::write(path.join("foreign"), b"keep").unwrap();
        } else {
            std::fs::write(
                f.models.join(&f.record.package_id).join("model.bin"),
                b"changed",
            )
            .unwrap();
        }
        assert_eq!(trial(&f, &operation).state, CheckState::Failed);
        assert!(!directory(&f, &operation).join("executed.marker").exists());
        if collision {
            assert_eq!(
                std::fs::read(directory(&f, &operation).join("foreign")).unwrap(),
                b"keep"
            );
        }
    }
}

#[test]
fn compatibility_identity_consent_and_prestart_cancellation_have_no_intent_or_execution() {
    let f = fixture(Engine::Llama, None);
    for (operation, review, cancelled) in [
        ("not-a-uuid".into(), f.record.review_hash.clone(), false),
        (uuid::Uuid::new_v4().to_string(), "a".repeat(64), false),
        (
            uuid::Uuid::new_v4().to_string(),
            f.record.review_hash.clone(),
            true,
        ),
        (
            f.record.package_id.clone(),
            f.record.review_hash.clone(),
            false,
        ),
    ] {
        assert!(check(
            &f.storage,
            &f.models,
            &operation,
            &f.record.package_id,
            &review,
            &|| cancelled
        )
        .is_err());
    }
    assert!(!f.app_data.path().join("model-checks").exists());
    assert!(f
        .storage
        .list_model_placements()
        .unwrap()
        .remove(0)
        .compatibility
        .is_none());
}

#[test]
fn compatibility_saved_artifacts_and_rehashed_invalid_report_are_not_trusted() {
    let f = fixture(Engine::Llama, None);
    let operation = uuid::Uuid::new_v4().to_string();
    trial(&f, &operation);
    std::fs::write(directory(&f, &operation).join("result.json"), b"{}").unwrap();
    assert!(check(
        &f.storage,
        &f.models,
        &operation,
        &f.record.package_id,
        &f.record.review_hash,
        &crate::test_support::never_cancelled
    )
    .unwrap_err()
    .contains("証拠"));
    let mut report = f
        .storage
        .model_check_record(&operation)
        .unwrap()
        .unwrap()
        .1
        .unwrap();
    report.settings["gpuLayers"] = serde_json::json!(99);
    assert!(report.validate(&f.record).is_err());
    let json = serde_json::to_string(&report).unwrap();
    drop(f.storage);
    let db = rusqlite::Connection::open(f.meetings.path().join("meetings.sqlite3")).unwrap();
    db.execute_batch("DROP TRIGGER model_compatibility_fixed;")
        .unwrap();
    db.execute(
        "UPDATE model_compatibility_checks SET report_json=?1,report_hash=?2 WHERE id=?3",
        rusqlite::params![json, mon_core::hash::sha256_hex(json.as_bytes()), operation],
    )
    .unwrap();
    drop(db);
    let reopened = Storage::open(f.meetings.path().into()).unwrap();
    assert!(reopened.list_model_placements().is_err());
}

#[test]
fn compatibility_restart_interrupts_pending_intent_without_running_or_deleting_models_or_logs() {
    let f = fixture(Engine::Llama, None);
    let operation = uuid::Uuid::new_v4().to_string();
    f.storage.begin_model_check(&operation, &f.record).unwrap();
    let path = directory(&f, &operation);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("stderr.log"), b"partial").unwrap();
    assert!(f
        .storage
        .prepare_backup_snapshot_for_test(&crate::test_support::never_cancelled)
        .is_err());
    drop(f.storage);
    let reopened = Storage::open(f.meetings.path().into()).unwrap();
    assert_eq!(
        reopened
            .model_check_record(&operation)
            .unwrap()
            .unwrap()
            .0
            .state,
        CheckState::Interrupted
    );
    assert_eq!(std::fs::read(path.join("stderr.log")).unwrap(), b"partial");
    assert!(!path.join("executed.marker").exists());
    assert!(
        reopened
            .list_model_placements()
            .unwrap()
            .remove(0)
            .placement_recorded
    );
    assert!(reopened
        .prepare_backup_snapshot_for_test(&crate::test_support::never_cancelled)
        .is_ok());
}

#[test]
fn compatibility_current_restart_keeps_placement_and_backup_omits_host_runtime_trials() {
    let f = fixture(Engine::Llama, None);
    let meeting = f.storage.list_meetings().unwrap();
    drop(f.storage);
    let reopened = Storage::open_with_models(f.meetings.path().into(), f.models.clone()).unwrap();
    assert_eq!(reopened.list_meetings().unwrap(), meeting);
    assert!(reopened
        .list_model_placements()
        .unwrap()
        .remove(0)
        .compatibility
        .is_none());
    let operation = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        check(
            &reopened,
            &f.models,
            &operation,
            &f.record.package_id,
            &f.record.review_hash,
            &crate::test_support::never_cancelled
        )
        .unwrap()
        .state,
        CheckState::Succeeded
    );
    let output = f.app_data.path().join("backup.monbackup");
    reopened
        .create_backup_archive(&output, &crate::test_support::never_cancelled)
        .unwrap();
    let bytes = std::fs::read(output).unwrap();
    assert!(!bytes
        .windows(operation.len())
        .any(|w| w == operation.as_bytes()));
    assert!(!bytes
        .windows("executed.marker".len())
        .any(|w| w == b"executed.marker"));
}
