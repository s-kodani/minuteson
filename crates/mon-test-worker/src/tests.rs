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
    let worker = install(dir.path(), "orphan", &[]);
    std::fs::remove_file(steps_path(&worker)).unwrap();
    let output = Command::new(&worker).output().unwrap();
    assert_eq!(output.status.code(), Some(99));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no steps next to"));
}
