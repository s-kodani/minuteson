use std::process::{Command, Stdio};

use super::*;

fn directory() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn installed_worker_writes_streams_records_arguments_and_exits_with_the_code() {
    let dir = directory();
    let record = dir.path().join("arguments.log");
    let pid = dir.path().join("pid");
    let worker = install(
        dir.path(),
        "fake-worker",
        &[
            Step::RecordArgs {
                path: record.clone(),
            },
            Step::WritePid { path: pid.clone() },
            Step::Stdout {
                text: "out\n".into(),
            },
            Step::Stderr {
                text: "err\n".into(),
            },
            Step::Exit { code: 7 },
            Step::Stdout {
                text: "never\n".into(),
            },
        ],
    );
    assert_eq!(
        worker.file_name().unwrap().to_string_lossy(),
        format!("fake-worker{}", std::env::consts::EXE_SUFFIX)
    );
    let output = Command::new(&worker)
        .args(["--model", "m.bin"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "out\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
    assert_eq!(
        std::fs::read_to_string(&record).unwrap(),
        "--model\nm.bin\n"
    );
    assert!(std::fs::read_to_string(&pid)
        .unwrap()
        .parse::<u32>()
        .is_ok());
}

#[test]
fn marker_file_selects_the_failure_exit_code_and_the_worker_succeeds_without_it() {
    let dir = directory();
    let marker = dir.path().join("fail");
    let worker = install(
        dir.path(),
        "sherpa-cli",
        &[
            Step::ExitIfExists {
                path: marker.clone(),
                code: 42,
            },
            Step::Stdout {
                text: "0.000 -- 4.000 speaker_00\n".into(),
            },
        ],
    );
    let run = || Command::new(&worker).output().unwrap();
    let ok = run();
    assert_eq!(ok.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&ok.stdout),
        "0.000 -- 4.000 speaker_00\n"
    );
    std::fs::write(&marker, b"").unwrap();
    let failed = run();
    assert_eq!(failed.status.code(), Some(42));
    assert!(failed.stdout.is_empty());
}

#[test]
fn hanging_worker_is_ended_only_by_the_test_and_is_not_a_clean_exit() {
    let dir = directory();
    let worker = install(dir.path(), "slow-worker", &[Step::Hang]);
    let mut child = Command::new(&worker).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert!(!status.success());
}

#[test]
fn worker_without_steps_fails_with_a_message() {
    let dir = directory();
    let worker = dir
        .path()
        .join(format!("orphan{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(built_worker(), &worker).unwrap();
    let output = Command::new(&worker).output().unwrap();
    assert_eq!(output.status.code(), Some(99));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no steps in"));
}

#[test]
fn copied_and_renamed_worker_keeps_its_steps_and_rewritten_steps_replace_them() {
    let dir = directory();
    let worker = install(dir.path(), "engine-cli", &[Step::Exit { code: 5 }]);
    let copy = dir
        .path()
        .join(format!("copied-engine{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&worker, &copy).unwrap();
    assert_eq!(Command::new(&copy).status().unwrap().code(), Some(5));
    set_steps(&worker, &[Step::Exit { code: 6 }]);
    assert_eq!(Command::new(&worker).status().unwrap().code(), Some(6));
}

#[test]
fn worker_file_places_outputs_next_to_the_absolute_input_and_rejects_relative_inputs() {
    let dir = directory();
    let unit = dir.path().join("unit");
    std::fs::create_dir(&unit).unwrap();
    let input = unit.join("input.wav");
    let worker = install(
        dir.path(),
        "whisper-cli",
        &[
            Step::WorkerFile {
                option: "--output-file".into(),
            },
            Step::RequireArgs {
                args: vec!["--output-file".into(), input.to_string_lossy().into_owned()],
                code: 3,
            },
            Step::WriteFile {
                path: "{worker_file}.json".into(),
                text: "{\"text\":\"ok\"}".into(),
            },
            Step::AppendFile {
                path: "{unit_dir}/executed.marker".into(),
                text: "ran\n".into(),
            },
            Step::WriteEnvironment {
                path: "{unit_dir}/env.log".into(),
            },
            Step::Zeros {
                count: 5,
                stderr: true,
            },
        ],
    );
    let output = Command::new(&worker)
        .arg("--output-file")
        .arg(&input)
        .env("MARK", "visible")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr, vec![0; 5]);
    let mut json = input.as_os_str().to_os_string();
    json.push(".json");
    assert_eq!(std::fs::read_to_string(json).unwrap(), "{\"text\":\"ok\"}");
    assert_eq!(
        std::fs::read_to_string(unit.join("executed.marker")).unwrap(),
        "ran\n"
    );
    assert!(std::fs::read_to_string(unit.join("env.log"))
        .unwrap()
        .contains("MARK=visible"));
    let relative = Command::new(&worker)
        .args(["--output-file", "input.wav"])
        .output()
        .unwrap();
    assert_eq!(relative.status.code(), Some(2));
    let extra = Command::new(&worker)
        .arg("--output-file")
        .arg(&input)
        .arg("--extra")
        .output()
        .unwrap();
    assert_eq!(extra.status.code(), Some(3));
}

#[test]
fn waiting_worker_continues_only_after_the_release_file_appears() {
    let dir = directory();
    let release = dir.path().join("release");
    let worker = install(
        dir.path(),
        "waiting",
        &[
            Step::WaitForFile {
                path: release.clone(),
            },
            Step::Stdout {
                text: "released".into(),
            },
        ],
    );
    let mut child = Command::new(&worker)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(child.try_wait().unwrap().is_none());
    std::fs::write(&release, b"").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"released");
}

#[test]
fn json_lines_answer_each_request_by_its_op_and_substitute_request_fields() {
    use std::io::Write;
    let dir = directory();
    let unit = dir.path().join("unit");
    std::fs::create_dir(&unit).unwrap();
    let worker = install(
        dir.path(),
        "resident",
        &[Step::JsonLines {
            rules: vec![
                Rule {
                    op: "shutdown".into(),
                    steps: vec![Step::Exit { code: 0 }],
                },
                Rule {
                    op: "infer".into(),
                    steps: vec![
                        Step::WriteFile {
                            path: "{request:directory}/first-frame".into(),
                            text: "{request_arg:--first-frame}".into(),
                        },
                        Step::WriteFile {
                            path: "{request:directory}/model.json".into(),
                            text: r#"{"model": "{json_request_arg:--model}"}"#.into(),
                        },
                        Step::Reply {
                            json: serde_json::json!({"id": "{request:id}", "op": "done", "pid": "{pid}"}),
                        },
                    ],
                },
                Rule {
                    op: "*".into(),
                    steps: vec![Step::Reply {
                        json: serde_json::json!({"id": "{request:id+1}", "op": "ready"}),
                    }],
                },
            ],
        }],
    );
    let mut child = Command::new(&worker)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let requests = [
        serde_json::json!({"id": 1, "op": "init"}),
        serde_json::json!({"id": 2, "op": "infer", "directory": unit, "args": ["--first-frame", "160", "--model", "a\\b \"c\""]}),
        serde_json::json!({"id": 3, "op": "shutdown"}),
    ];
    for request in &requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies[0], serde_json::json!({"id": 2, "op": "ready"}));
    assert_eq!(replies[1]["id"], 2);
    assert_eq!(replies[1]["op"], "done");
    assert!(replies[1]["pid"].as_str().unwrap().parse::<u32>().is_ok());
    let model: serde_json::Value =
        serde_json::from_slice(&std::fs::read(unit.join("model.json")).unwrap()).unwrap();
    assert_eq!(model["model"], "a\\b \"c\"");
    assert_eq!(replies.len(), 2);
    assert_eq!(
        std::fs::read_to_string(unit.join("first-frame")).unwrap(),
        "160"
    );
}

#[test]
fn conditions_choose_between_steps_and_written_size_reaches_the_reply() {
    let dir = directory();
    let marker = dir.path().join("marker");
    let worker = install(
        dir.path(),
        "conditional",
        &[Step::If {
            condition: Condition::All(vec![
                Condition::ArgPresent {
                    arg: "--resident".into(),
                },
                Condition::Not(Box::new(Condition::Exists {
                    path: marker.clone(),
                })),
            ]),
            then: vec![
                Step::WriteFile {
                    path: dir.path().join("out.json"),
                    text: "12345".into(),
                },
                Step::Reply {
                    json: serde_json::json!({"bytes": "{written_bytes}", "more": "{written_bytes+1}"}),
                },
            ],
            otherwise: vec![Step::Exit { code: 4 }],
        }],
    );
    let output = Command::new(&worker).arg("--resident").output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        r#"{"bytes":5,"more":6}"#
    );
    assert_eq!(Command::new(&worker).status().unwrap().code(), Some(4));
    std::fs::write(&marker, b"").unwrap();
    assert_eq!(
        Command::new(&worker)
            .arg("--resident")
            .status()
            .unwrap()
            .code(),
        Some(4)
    );
}

#[test]
fn equals_options_frame_spans_and_argument_conditions_read_the_arguments() {
    let dir = directory();
    let worker = install(
        dir.path(),
        "arguments",
        &[Step::If {
            condition: Condition::ArgEquals {
                option: "--predict".into(),
                value: "64".into(),
            },
            then: vec![Step::Stdout {
                text: "{arg:--model=} {span_us:--first,--end}".into(),
            }],
            otherwise: vec![Step::Exit { code: 3 }],
        }],
    );
    let output = Command::new(&worker)
        .args(["--model=a b", "--first", "16000", "--end", "48000"])
        .args(["--predict", "64"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "a b 2000000");
    let other = Command::new(&worker).args(["--predict", "8"]).status();
    assert_eq!(other.unwrap().code(), Some(3));
    let mut wrapped = vec![Step::If {
        condition: Condition::ArgContains {
            text: "unit-1-".into(),
        },
        then: vec![Step::Exit { code: 42 }],
        otherwise: vec![],
    }];
    wrapped.extend(steps(&worker));
    set_steps(&worker, &wrapped);
    let failed = Command::new(&worker)
        .args(["/jobs/unit-1-a", "--predict", "64"])
        .status();
    assert_eq!(failed.unwrap().code(), Some(42));
    let kept = Command::new(&worker).args(["--predict", "64"]).status();
    assert!(kept.unwrap().success());
}
