use super::test_support::fixture;
use super::*;
use mon_native::test_support::process_exists;
use mon_test_worker::{Rule, Step};
use serde_json::json;
use std::time::{Duration, Instant};
fn start(root: &Path, index: usize) -> Run {
    let dir = root.join(format!("unit-{index}"));
    std::fs::create_dir(&dir).unwrap();
    let mut command = OwnedCommand::new(Path::new("/unused-frozen-cli")).unwrap();
    command.command.arg("--model").arg("/same-model");
    // Windows selects the Vulkan worker for whisper unless the job asks for the CPU.
    #[cfg(windows)]
    command.command.arg("--no-gpu");
    Run::spawn(&mut command, "whisper", &dir, "stdout.log", "stderr.log").unwrap()
}
fn wait(run: &mut Run) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if run.try_wait()?.is_some() {
            return Ok(());
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn rule(op: &str, steps: Vec<Step>) -> Rule {
    Rule {
        op: op.into(),
        steps,
    }
}
fn answer(op: &str) -> Step {
    Step::Reply {
        json: json!({"protocol": 1, "id": "{request:id}", "op": op, "message": "canonical_pcm_range_v1"}),
    }
}
/// Answers every request and records its process ID in the unit folder.
fn worker() -> Vec<Step> {
    vec![Step::JsonLines {
        rules: vec![
            rule("shutdown", vec![Step::Exit { code: 0 }]),
            rule(
                "infer",
                vec![
                    Step::WriteFile {
                        path: "{request:directory}/pid".into(),
                        text: "{pid}".into(),
                    },
                    answer("done"),
                ],
            ),
            rule("*", vec![answer("ready")]),
        ],
    }]
}
#[test]
fn resident_reuses_one_process_and_releases_it_at_job_end() {
    let (_tmp, root, snapshot) = fixture(&worker());
    let pid;
    {
        let _scope = Scope::enter(&root, Some(&snapshot)).unwrap();
        wait(&mut start(&root, 0)).unwrap();
        wait(&mut start(&root, 1)).unwrap();
        pid = std::fs::read_to_string(root.join("unit-0/pid")).unwrap();
        assert_eq!(
            pid,
            std::fs::read_to_string(root.join("unit-1/pid")).unwrap()
        );
    }
    assert!(!process_exists(pid.parse().unwrap()));
    assert!(!enabled());
}
#[test]
fn resident_does_not_launch_for_completed_jobs_or_reuse_failed_responses() {
    let (_tmp, root, snapshot) = fixture(&[Step::JsonLines {
        rules: vec![rule(
            "infer",
            vec![Step::Reply {
                json: json!({"protocol": 1, "id": "{request:id+1}", "op": "done"}),
            }],
        )],
    }]);
    {
        let _scope = Scope::enter(&root, Some(&snapshot)).unwrap();
        assert!(!root.join("unit-0").exists());
        let mut run = start(&root, 0);
        assert!(wait(&mut run).unwrap_err().contains("応答ID"));
        let dir = root.join("after-error");
        std::fs::create_dir(&dir).unwrap();
        assert!(Run::spawn(
            &mut OwnedCommand::new(Path::new("/unused")).unwrap(),
            "whisper",
            &dir,
            "out",
            "err"
        )
        .is_err());
    }
}
#[test]
fn resident_snapshot_is_path_free_and_worker_tampering_is_rejected() {
    let (_tmp, root, snapshot) = fixture(&worker());
    let saved = serde_json::to_string(&snapshot).unwrap();
    assert!(!saved.contains(root.to_str().unwrap()));
    let path = resolve(&snapshot, &root).unwrap().path;
    std::fs::write(&path, b"tampered").unwrap();
    assert!(resolve(&snapshot, &root).is_err());
    let mut wrong = snapshot.clone();
    wrong.name = "../escape".into();
    assert!(wrong.validate().is_err());
}
#[test]
fn resident_pause_terminates_an_inflight_request_within_the_stop_budget() {
    let (_tmp, root, snapshot) = fixture(&[Step::JsonLines {
        rules: vec![rule(
            "infer",
            vec![
                Step::WriteFile {
                    path: "{request:directory}/pid.next".into(),
                    text: "{pid}".into(),
                },
                Step::Rename {
                    from: "{request:directory}/pid.next".into(),
                    to: "{request:directory}/pid".into(),
                },
                Step::Hang,
            ],
        )],
    }]);
    let start_time;
    let pid;
    {
        let _scope = Scope::enter(&root, Some(&snapshot)).unwrap();
        let mut run = start(&root, 0);
        let ready = root.join("unit-0/pid");
        let deadline = Instant::now();
        while !ready.is_file() {
            run.try_wait().unwrap();
            assert!(deadline.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        pid = std::fs::read_to_string(ready).unwrap();
        start_time = Instant::now();
        // A scheduler cancellation returns without advancing the checkpoint.
    }
    assert!(start_time.elapsed() < Duration::from_secs(15));
    assert!(!process_exists(pid.parse().unwrap()));
}
