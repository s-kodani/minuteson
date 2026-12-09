use super::*;

#[test]
fn framing_rejects_invalid_worker_messages() {
    let id = Uuid::new_v4();
    let valid = format!("{{\"op\":\"cancelled\",\"attemptId\":\"{id}\",\"protocol\":1}}");
    assert!(matches!(
        read_reply(&mut format!("{valid}\n").as_bytes()),
        Ok(Some(Reply::Cancelled { .. }))
    ));
    for invalid in [
        valid.clone(),
        valid.replace("1}", "1,\"protocol\":1}\n"),
        valid.replace("1}", "1,\"finished\":true}\n"),
        valid.replace("1}", "\"1\"}\n"),
        valid.replace("cancelled", "unknown") + "\n",
        format!("{{\"op\":\"progress\",\"attemptId\":\"{id}\",\"protocol\":1,\"phase\":\"decoding\",\"percent\":null}}\n"),
        "x".repeat(MAX_EVENT + 1) + "\n",
    ] {
        assert!(read_reply(&mut invalid.as_bytes()).is_err(), "{invalid:?}");
    }
    assert!(read_reply(&mut &b"\"\xff\"\n"[..]).is_err());
    assert!(matches!(read_reply(&mut &[][..]), Ok(None)));
}

const DENY_CANCEL: fn() -> bool = || false;

fn proof(path: &Path) -> Fingerprint {
    Fingerprint::capture(path, &DENY_CANCEL).unwrap()
}

fn request<'a>(
    worker: &'a Fingerprint,
    model: &'a Fingerprint,
    audio: &'a Fingerprint,
    directory: &'a Path,
    frames: u64,
) -> Request<'a> {
    Request {
        device: DeviceCheck::Legacy,
        worker,
        model,
        audio,
        directory,
        input_frames: NonZeroU64::new(frames).unwrap(),
        max_output_bytes: NonZeroU64::new(1024 * 1024).unwrap(),
        threads: 4,
        backend: Backend::Cpu,
        vad: None,
        load_timeout: Duration::from_secs(15),
        inference_timeout: Duration::from_secs(30),
    }
}

mod fixtures {
    use super::*;
    use mon_test_worker::Step;
    use serde_json::{json, Value};
    use std::cell::Cell;

    /// A whole-input worker message for the attempt.
    fn emit(op: &str, fields: Value) -> Step {
        let mut json = json!({"protocol": 1, "attemptId": "{request:attemptId}", "op": op});
        json.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        Step::Reply { json }
    }

    fn progress(fields: Value) -> Step {
        emit("progress", fields)
    }

    /// The whole-input protocol of the native worker, with the fault named by the test.
    /// A failed check ends the worker with code 1, as a failed assertion would.
    fn steps(fault: &str) -> Vec<Step> {
        let mut steps = vec![
            Step::ReadRequest { code: 1 },
            Step::Stderr {
                text: "[{pid}, \"{json_cwd}\"]\n".into(),
            },
            emit(
                "ready",
                json!({
                    "capability": if fault == "capability" { "wrong" } else { "whisper_whole_input_v1" },
                    "resultSchemaVersion": 1,
                }),
            ),
            Step::ReadRequest { code: 1 },
            Step::RequireRequest {
                field: "op".into(),
                value: json!("infer"),
                code: 1,
            },
            Step::RequireNoRequestField {
                field: "prompt".into(),
                code: 1,
            },
            Step::RequireNoRequestField {
                field: "offset".into(),
                code: 1,
            },
            Step::RequireAbsoluteRequestPath {
                field: "inputPath".into(),
                code: 1,
            },
            Step::RequireAbsoluteRequestPath {
                field: "modelPath".into(),
                code: 1,
            },
            progress(json!({"phase": "loadingModel"})),
        ];
        if matches!(fault, "cooperate" | "unresponsive" | "late") {
            steps.extend([
                Step::ReadRequest { code: 1 },
                Step::RequireRequest {
                    field: "op".into(),
                    value: json!("cancel"),
                    code: 1,
                },
                Step::RequireRequest {
                    field: "protocol".into(),
                    value: json!(1),
                    code: 1,
                },
            ]);
            match fault {
                "unresponsive" => steps.push(Step::SleepMs { millis: 60_000 }),
                "late" => steps.push(emit(
                    "finished",
                    json!({"consumedInputFrames": 16000, "outputBytes": 1, "backend": "cpu"}),
                )),
                _ => steps.push(emit("cancelled", json!({}))),
            }
            steps.extend([Step::DrainStdin, Step::Exit { code: 0 }]);
            return steps;
        }
        steps.extend([
            emit(
                "backendReady",
                json!({"backend": if fault == "backend" { "metal" } else { "cpu" }}),
            ),
            progress(json!({"phase": "readingAudio", "readFrames": 0})),
            progress(json!({"phase": "readingAudio", "readFrames": "{request:inputFrames}"})),
            progress(json!({"phase": "preprocessing"})),
        ]);
        if fault == "stale" {
            steps.push(Step::Reply {
                json: json!({
                    "protocol": 1,
                    "attemptId": "00000000-0000-0000-0000-000000000000",
                    "op": "progress",
                    "phase": "decoding",
                    "percent": 0,
                }),
            });
        }
        if fault == "backwards" {
            steps.push(progress(json!({"phase": "decoding", "percent": 10})));
            steps.push(progress(json!({"phase": "decoding", "percent": 5})));
        }
        if fault == "truncated" {
            steps.push(Step::Exit { code: 0 });
            return steps;
        }
        let start = if fault == "timestamp" { -1 } else { 500_000 };
        let result = format!(
            "{{\"schemaVersion\": 1, \"attemptId\": \"{{request:attemptId}}\", \"inputFrames\": 16000, \"backend\": \"cpu\", \"segments\": [{{\"startUs\": {start}, \"endUs\": 1500000, \"text\": \"確認\"}}]}}"
        );
        if fault == "link" {
            steps.extend([
                Step::WriteFile {
                    path: "extra.json".into(),
                    text: result,
                },
                Step::HardLink {
                    from: "extra.json".into(),
                    to: "result.json".into(),
                },
            ]);
        } else {
            steps.push(Step::WriteFile {
                path: "result.json".into(),
                text: result,
            });
        }
        let finished = |size: &str| {
            emit(
                "finished",
                json!({"consumedInputFrames": 16000, "outputBytes": size, "backend": "cpu"}),
            )
        };
        steps.push(finished(if fault == "size" {
            "{written_bytes+1}"
        } else {
            "{written_bytes}"
        }));
        if fault == "duplicate" {
            steps.push(finished("{written_bytes}"));
        }
        steps.extend([
            Step::DrainStdin,
            Step::Exit {
                code: if fault == "exit" { 2 } else { 0 },
            },
        ]);
        steps
    }

    fn run_fixture(fault: &str) -> (Result<Option<ResultFile>, String>, Duration) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let worker = mon_test_worker::install(&root, fault, &steps(fault));
        let model = root.join("model");
        std::fs::write(&model, b"model").unwrap();
        let audio = root.join("audio.wav");
        let mut wav = mon_media::audio::wave::header(16_000).unwrap();
        wav.resize(wav.len() + 32_000, 0);
        std::fs::write(&audio, wav).unwrap();
        let directory = root.join("run".repeat(65)).join("artifacts");
        std::fs::create_dir(directory.parent().unwrap()).unwrap();
        crate::native_fs::private_directories(&directory, false).unwrap();
        let worker = proof(&worker);
        let model = proof(&model);
        let audio = proof(&audio);
        let params = request(&worker, &model, &audio, &directory, 16_000);
        let cancel_at = Cell::new(None);
        let result = run(
            &params,
            params.attempt(),
            &|| cancel_at.get().is_some(),
            &mut |progress| {
                if matches!(fault, "cooperate" | "unresponsive" | "late")
                    && progress == Progress::LoadingModel
                {
                    cancel_at.set(Some(Instant::now()));
                }
                Ok(())
            },
        );
        let elapsed = cancel_at.get().map_or(Duration::ZERO, |at| at.elapsed());
        let log = std::fs::read_to_string(directory.join("worker.log")).unwrap();
        let (pid, result_directory): (u32, std::path::PathBuf) =
            serde_json::from_str(log.lines().next().expect("missing worker observation")).unwrap();
        assert_ne!(result_directory, directory);
        assert!(!result_directory.exists(), "一時ディレクトリが残っています");
        assert!(
            !mon_native::test_support::process_exists(pid),
            "子プロセスが残っています"
        );
        (result, elapsed)
    }

    #[test]
    fn accepts_only_the_attempts_valid_closed_result() {
        let result = run_fixture("ok").0.unwrap().unwrap();
        assert_eq!(result.segments[0].end_us, 1_000_000);
        assert_eq!(result.segments[0].text, "確認");
        assert_eq!(result.sha256.len(), 64);
        for fault in [
            "capability",
            "backend",
            "stale",
            "backwards",
            "truncated",
            "timestamp",
            "link",
            "size",
            "duplicate",
            "exit",
        ] {
            assert!(run_fixture(fault).0.is_err(), "{fault}");
        }
    }

    #[test]
    fn cancels_cooperatively_and_reaps_an_unresponsive_worker() {
        for fault in ["cooperate", "late", "unresponsive"] {
            let (result, elapsed) = run_fixture(fault);
            assert!(result.unwrap().is_none(), "{fault}");
            assert!(elapsed < Duration::from_secs(5), "{fault}: {elapsed:?}");
            if fault == "unresponsive" {
                assert!(elapsed >= CANCEL_GRACE, "{elapsed:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires a built test worker, model, and synthetic WAV"]
fn native_whisper_whole_adapter() {
    let read = |name: &str| proof(Path::new(&std::env::var(name).unwrap()));
    let worker = read("MON_WHISPER_WHOLE_WORKER");
    let model = read("MON_WHISPER_WHOLE_MODEL");
    let audio = read("MON_WHISPER_WHOLE_AUDIO");
    let mut wave = File::open(&audio.path).unwrap();
    let frames = mon_media::audio::wave::inspect(&mut wave, audio.size)
        .unwrap()
        .frames;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let artifacts = root
        .join("long".repeat(45))
        .join("analysis")
        .join("attempt");
    std::fs::create_dir_all(&artifacts).unwrap();
    let mut params = request(&worker, &model, &audio, &artifacts, frames);
    params.load_timeout = Duration::from_secs(60);
    params.inference_timeout = Duration::from_secs(90);
    params.backend = match std::env::var("MON_WHISPER_WHOLE_BACKEND").as_deref() {
        Ok("cpu") | Err(std::env::VarError::NotPresent) => Backend::Cpu,
        Ok("metal") => Backend::Metal,
        Ok("vulkan") => Backend::Vulkan,
        other => panic!("unknown whole-input backend: {other:?}"),
    };
    let result = run(&params, params.attempt(), &DENY_CANCEL, &mut |_| Ok(()))
        .unwrap()
        .unwrap();
    assert!(!result.segments.is_empty());
    assert_eq!(result.sha256.len(), 64);
    assert!(!artifacts.join("result.json").exists());

    let cancelled_directory = root.join("cancelled");
    std::fs::create_dir(&cancelled_directory).unwrap();
    params.directory = &cancelled_directory;
    let stopping = std::cell::Cell::new(false);
    assert!(run(
        &params,
        params.attempt(),
        &|| stopping.get(),
        &mut |event| {
            if event == Progress::LoadingModel {
                stopping.set(true);
            }
            Ok(())
        }
    )
    .unwrap()
    .is_none());
    assert!(stopping.get());

    let invalid_model = root.join("invalid-model");
    std::fs::write(&invalid_model, b"invalid ggml").unwrap();
    let invalid_model = proof(&invalid_model);
    let failed_directory = root.join("failed");
    std::fs::create_dir(&failed_directory).unwrap();
    params.directory = &failed_directory;
    params.model = &invalid_model;
    assert!(run(&params, params.attempt(), &DENY_CANCEL, &mut |_| Ok(())).is_err());
    assert!(failed_directory.join("worker.log").is_file());
}
