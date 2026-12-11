use super::*;
use crate::local_engine::Fingerprint;
use mon_models::engine::diarization::NEMO_SPEECH;
use mon_test_worker::Step;

fn never() -> bool {
    false
}

fn config(directory: &Path) -> SherpaConfig {
    let files: Vec<_> = ["engine-library", "diarization.gguf", "embedding.onnx"]
        .into_iter()
        .map(|name| {
            let path = directory.join(name);
            std::fs::write(&path, b"fixture").unwrap();
            Fingerprint::capture(&path, &never).unwrap()
        })
        .collect();
    SherpaConfig {
        executable: Some(files[0].clone()),
        segmentation_model: files[1].clone(),
        embedding_model: files[2].clone(),
        runtime_libraries: vec![],
        threads: 2,
        cluster_threshold_milli: 1100,
        window_shift_milli: 100,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
        backend: Some(NEMO_SPEECH.into()),
    }
}

/// A stand-in for `mon-diarization-helper` that records how it was started.
fn helper(config: &SherpaConfig, body: &[Step]) -> std::path::PathBuf {
    let library = &config.executable.as_ref().unwrap().path;
    let directory = library.parent().unwrap().to_owned();
    let mut steps = vec![
        Step::RecordArgs {
            path: "{unit_dir}/args.txt".into(),
        },
        Step::WriteEnvironment {
            path: "{unit_dir}/environment.txt".into(),
        },
    ];
    steps.extend_from_slice(body);
    crate::test_support::fake_worker(&directory, "fake-helper", "wave", &steps)
}

fn run(
    config: &SherpaConfig,
    helper: &Path,
    unit: &Path,
    plan: Plan,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<(Vec<Segment>, Provenance)>, String> {
    run_track(config, helper, unit, 1_000_000, plan, cancelled, &|_| {})
}

fn row(start: &str, length: &str, speaker: u32) -> String {
    format!("SPEAKER mon 1 {start} {length} <NA> <NA> speaker_{speaker} <NA> <NA>\n")
}

fn print(text: &str) -> Step {
    Step::Stdout { text: text.into() }
}

fn on_gpu(steps: Vec<Step>) -> Step {
    Step::IfArg {
        option: "--device".into(),
        value: Device::GPU.argument().into(),
        steps,
    }
}

fn gpu_unavailable() -> Step {
    on_gpu(vec![
        Step::Stderr {
            text: "use_gpu=true but no matching GPU device found (gpu_device_idx=0)\n".into(),
        },
        Step::Exit { code: 1 },
    ])
}

/// A one second meeting WAV in a new work folder.
fn unit(root: &Path, name: &str) -> std::path::PathBuf {
    let unit = root.join(name);
    std::fs::create_dir(&unit).unwrap();
    crate::test_support::write_wave(&unit.join("input.wav"));
    unit
}

fn devices(unit: &Path) -> Vec<String> {
    let args = std::fs::read_to_string(unit.join("args.txt")).unwrap_or_default();
    let args: Vec<_> = args.lines().collect();
    args.windows(2)
        .filter(|pair| pair[0] == "--device")
        .map(|pair| pair[1].to_owned())
        .collect()
}

fn plan() -> Plan {
    Plan {
        gpu: Some(Duration::from_secs(15)),
        cpu: Duration::from_secs(15),
    }
}

#[test]
fn rttm_is_sorted_clamped_and_numbered_from_zero() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let text = format!(
        "{}{}{}",
        row("2.000", "1.000", 3),
        row("0.000", "1.759", 1),
        // Speech that reaches the end is reported just past it.
        row("3.500", "0.510", 3),
    )
    .replace('\n', "\r\n");
    let segments = parse_output(text.as_bytes(), &config, None, 4_000_000).unwrap();
    let observed: Vec<_> = segments
        .iter()
        .map(|s| (s.start_us, s.end_us, s.speaker))
        .collect();
    assert_eq!(
        observed,
        vec![
            (0, 1_759_000, 0),
            (2_000_000, 3_000_000, 1),
            (3_500_000, 4_000_000, 1)
        ]
    );
    // Silence produces no rows.
    assert!(parse_output(b"", &config, None, 4_000_000)
        .unwrap()
        .is_empty());
}

#[test]
fn rttm_that_is_malformed_out_of_range_or_over_the_speaker_limit_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let valid = row("0.000", "0.500", 1);
    for text in [
        "nemo-speech started\n".into(),
        valid.replace("SPEAKER", "LEXEME"),
        valid.replace(" mon ", " other "),
        valid.replace("<NA> <NA> speaker_1", "text <NA> speaker_1"),
        valid.replace("speaker_1", "alice"),
        row("0", "0.500", 1),
        row("-0.100", "0.500", 1),
        row("0.000", "0.000", 1),
        row("1.000", "0.500", 1),
        row("0.500", "0.601", 1),
        format!("{valid}{valid}"),
    ] {
        assert!(
            parse_output(text.as_bytes(), &config, None, 1_000_000).is_err(),
            "{text}"
        );
    }
    let speakers = |count: u32| {
        (0..count)
            .map(|n| row(&format!("0.{n:03}"), "0.500", n))
            .collect::<String>()
    };
    assert_eq!(
        parse_output(speakers(8).as_bytes(), &config, None, 1_000_000)
            .unwrap()
            .len(),
        8
    );
    assert!(
        parse_output(speakers(9).as_bytes(), &config, None, 1_000_000)
            .unwrap_err()
            .contains("上限（8人）")
    );
    // The model cannot be told how many people spoke.
    assert!(parse_output(valid.as_bytes(), &config, Some(2), 1_000_000)
        .unwrap_err()
        .contains("話者数を指定できません"));
}

#[test]
fn the_gpu_gets_the_frozen_arguments_and_an_isolated_environment() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let helper = helper(&config, &[print(&row("0.000", "0.500", 1))]);
    let unit = unit(root.path(), "unit");
    let (segments, execution) = run(&config, &helper, &unit, plan(), &never)
        .unwrap()
        .unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(
        execution,
        Provenance {
            preset: "v3-offline".into(),
            device: Device::GPU,
            gpu_fallback: false,
        }
    );
    let wav = unit.join("input.wav").canonicalize().unwrap();
    let args = std::fs::read_to_string(unit.join("args.txt")).unwrap();
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "--protocol-version",
            "1",
            "--library",
            config.executable.as_ref().unwrap().path.to_str().unwrap(),
            "--model",
            config.segmentation_model.path.to_str().unwrap(),
            "--wave",
            wav.to_str().unwrap(),
            "--device",
            "gpu",
        ]
    );
    let environment = std::fs::read_to_string(unit.join("environment.txt")).unwrap();
    assert!(environment.lines().any(|line| line == "LC_ALL=C"));
    let cache = environment
        .lines()
        .find_map(|line| line.strip_prefix("NEMO_SPEECH_MODEL_DIR="))
        .unwrap();
    assert!(Path::new(cache).starts_with(unit.canonicalize().unwrap()));
    assert!(!environment.lines().any(|line| line.starts_with("HOME=")
        || line.starts_with("USERPROFILE=")
        || line.starts_with("HTTPS_PROXY=")));
    assert!(unit.join("stdout.log").is_file());
}

#[test]
fn a_failed_gpu_process_is_retried_once_on_the_cpu() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let helper = helper(
        &config,
        &[gpu_unavailable(), print(&row("0.000", "0.500", 1))],
    );
    let unit = unit(root.path(), "unit");
    let (segments, execution) = run(&config, &helper, &unit, plan(), &never)
        .unwrap()
        .unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(execution.device, Device::Cpu);
    assert!(execution.gpu_fallback);
    execution.validate().unwrap();
    assert_eq!(devices(&unit), [Device::GPU.argument(), "cpu"]);
    // The saved output belongs to the CPU run; the GPU log stays apart.
    assert!(std::fs::read_to_string(unit.join("gpu/stderr.log"))
        .unwrap()
        .contains("no matching GPU device"));
    assert_eq!(std::fs::read(unit.join("stderr.log")).unwrap(), b"");
}

#[test]
fn failure_on_both_devices_is_reported_after_one_attempt_each() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let helper = helper(&config, &[Step::Exit { code: 7 }]);
    let unit = unit(root.path(), "unit");
    assert!(run(&config, &helper, &unit, plan(), &never)
        .unwrap_err()
        .contains("話者分離ヘルパーが失敗しました"));
    assert_eq!(devices(&unit), [Device::GPU.argument(), "cpu"]);
}

#[test]
fn progress_comes_from_the_helper_and_does_not_go_back_on_the_cpu_retry() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let report = |text: &str| Step::Stderr { text: text.into() };
    let helper = helper(
        &config,
        &[
            on_gpu(vec![report("progress 40.00%\n"), Step::Exit { code: 1 }]),
            // The CPU starts from the beginning of the audio again.
            report("progress 25.00%\n"),
            Step::SleepMs { millis: 600 },
            report("progress 100.00%\n"),
        ],
    );
    let unit = unit(root.path(), "unit");
    let seen = std::cell::RefCell::new(Vec::new());
    run_track(
        &config,
        &helper,
        &unit,
        1_000_000,
        plan(),
        &never,
        &|value| seen.borrow_mut().push(value),
    )
    .unwrap()
    .unwrap();
    let seen = seen.into_inner();
    assert_eq!(seen.first(), Some(&4000), "{seen:?}");
    assert_eq!(seen.last(), Some(&10000), "{seen:?}");
    assert!(seen.windows(2).all(|pair| pair[0] < pair[1]), "{seen:?}");
    // The CPU fills only the part of the bar that the GPU had not reached.
    assert_eq!(retry_progress(4000, 0), 4000);
    assert_eq!(retry_progress(4000, 2500), 5500);
    assert_eq!(retry_progress(4000, 10000), 10000);
    assert_eq!(retry_progress(0, 2500), 2500);
}

#[test]
fn invalid_output_and_excessive_logs_do_not_switch_devices() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    for (name, step, message) in [
        ("invalid", print("garbage\n"), "出力形式"),
        (
            "flood",
            Step::Zeros {
                count: MAX_LOG_BYTES + 1,
                stderr: true,
            },
            "上限",
        ),
    ] {
        let helper = helper(&config, &[step]);
        let unit = unit(root.path(), name);
        let error = run(&config, &helper, &unit, plan(), &never).unwrap_err();
        assert!(error.contains(message), "{error}");
        assert_eq!(devices(&unit), [Device::GPU.argument()]);
    }
}

#[test]
fn cancellation_and_the_time_limit_stop_the_process_without_a_cpu_retry() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let helper = helper(
        &config,
        &[
            Step::WritePid {
                path: "{unit_dir}/child.pid".into(),
            },
            Step::WriteFile {
                path: "{unit_dir}/child.ready".into(),
                text: String::new(),
            },
            Step::SleepMs { millis: 30_000 },
        ],
    );
    for pause in [true, false] {
        let unit = unit(root.path(), if pause { "pause" } else { "timeout" });
        let result = run(
            &config,
            &helper,
            &unit,
            Plan {
                gpu: Some(Duration::from_secs(if pause { 20 } else { 3 })),
                cpu: Duration::from_secs(20),
            },
            // Cancel only once the child is running.
            &|| pause && unit.join("child.ready").is_file(),
        );
        if pause {
            assert!(result.unwrap().is_none());
        } else {
            assert!(result.unwrap_err().contains("制限時間"));
        }
        assert_eq!(devices(&unit), [Device::GPU.argument()]);
        let pid = std::fs::read_to_string(unit.join("child.pid")).unwrap();
        assert!(!mon_native::test_support::process_exists(
            pid.trim().parse().unwrap()
        ));
    }
}

#[test]
fn the_installation_check_runs_on_the_cpu_only() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let helper = helper(&config, &[Step::Exit { code: 0 }]);
    let unit = unit(root.path(), "unit");
    let (segments, execution) = run(
        &config,
        &helper,
        &unit,
        Plan::cpu_only(Duration::from_secs(15)),
        &never,
    )
    .unwrap()
    .unwrap();
    assert!(segments.is_empty());
    assert_eq!(execution.device, Device::Cpu);
    assert!(!execution.gpu_fallback);
    assert_eq!(devices(&unit), ["cpu"]);
}

#[test]
fn a_part_of_a_recording_is_rejected_before_launching() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let helper = helper(&config, &[]);
    crate::test_support::write_wave(&root.path().join("source.wav"));
    let unit = root.path().join("unit");
    std::fs::create_dir(&unit).unwrap();
    crate::transcription::input::Input::new(&root.path().join("source.wav"), 0, 8000, &never)
        .unwrap()
        .write(&unit)
        .unwrap();
    assert!(
        run_track(&config, &helper, &unit, 500_000, plan(), &never, &|_| {})
            .unwrap_err()
            .contains("音声ファイル全体")
    );
    assert!(!unit.join("gpu").exists());
}

#[test]
fn the_cpu_limit_is_longer_than_the_gpu_limit_and_both_stay_bounded() {
    let hour = Plan::for_audio(3_600_000_000);
    assert_eq!(hour.gpu, Some(Duration::from_secs(600 + 3600)));
    assert_eq!(hour.cpu, Duration::from_secs(1800 + 4 * 3600));
    let longest = Plan::for_audio(i64::MAX / 8);
    assert_eq!(longest.cpu, Duration::from_secs(24 * 3600));
    assert_eq!(longest.gpu, Some(Duration::from_secs(24 * 3600)));
}

/// Real components: `MON_NEMO_HELPER` (the built helper), `MON_NEMO_LIBRARY`
/// (nemo_speech_asr_c in the extracted release), `MON_NEMO_MODEL`,
/// `MON_TITANET_MODEL` and `MON_NEMO_WAV` (16 kHz mono PCM16).
/// `MON_NEMO_DEVICE=cpu` skips the GPU. With `MON_NEMO_CLI` (the release's
/// `nemo-speech`), the output must equal `diarize --preset v3-offline`.
#[test]
#[ignore = "requires MON_NEMO_HELPER, MON_NEMO_LIBRARY, MON_NEMO_MODEL, MON_TITANET_MODEL and MON_NEMO_WAV"]
fn real_nemo_speech_diarizes_a_complete_wav() {
    let path = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
    let capture = |name: &str| Fingerprint::capture(&path(name), &never).unwrap();
    let config = SherpaConfig {
        executable: Some(capture("MON_NEMO_LIBRARY")),
        segmentation_model: capture("MON_NEMO_MODEL"),
        embedding_model: capture("MON_TITANET_MODEL"),
        runtime_libraries: vec![],
        threads: 4,
        cluster_threshold_milli: 1100,
        window_shift_milli: 100,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
        backend: Some(NEMO_SPEECH.into()),
    };
    let root = tempfile::tempdir().unwrap();
    let unit = root.path().join("unit");
    std::fs::create_dir(&unit).unwrap();
    std::fs::copy(path("MON_NEMO_WAV"), unit.join("input.wav")).unwrap();
    let mut file = File::open(unit.join("input.wav")).unwrap();
    let size = file.metadata().unwrap().len();
    let frames = mon_media::audio::wave::inspect(&mut file, size)
        .unwrap()
        .frames;
    let duration_us = (frames * 1_000_000 / 16000) as i64;
    let plan = if std::env::var("MON_NEMO_DEVICE").is_ok_and(|v| v == "cpu") {
        Plan::cpu_only(Duration::from_secs(600))
    } else {
        Plan::for_audio(duration_us)
    };
    let seen = std::cell::RefCell::new(Vec::new());
    let started = Instant::now();
    let (segments, execution) = run_track(
        &config,
        &path("MON_NEMO_HELPER"),
        &unit,
        duration_us,
        plan,
        &never,
        &|value| seen.borrow_mut().push(value),
    )
    .unwrap()
    .unwrap();
    let elapsed = started.elapsed();
    let seen = seen.into_inner();
    assert!(seen.windows(2).all(|pair| pair[0] < pair[1]), "{seen:?}");
    assert_eq!(seen.last(), Some(&10000));
    let speakers: BTreeSet<_> = segments.iter().map(|s| s.speaker).collect();
    println!(
        "audio={:.1}s elapsed={:.2}s device={:?} fallback={} segments={} speakers={} progress_updates={}",
        duration_us as f64 / 1e6,
        elapsed.as_secs_f64(),
        execution.device,
        execution.gpu_fallback,
        segments.len(),
        speakers.len(),
        seen.len()
    );
    if std::env::var_os("MON_NEMO_CLI").is_some() {
        let device = match execution.device {
            Device::Vulkan => "vulkan:0",
            Device::Metal => "metal",
            Device::Cpu => "cpu",
        };
        let output = std::process::Command::new(path("MON_NEMO_CLI"))
            .arg("diarize")
            .arg(unit.join("input.wav"))
            .arg("--model")
            .arg(path("MON_NEMO_MODEL"))
            .args(["--preset", "v3-offline", "--format", "rttm"])
            .args(["--recording-id", "mon", "--device", device])
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace('\r', "");
        assert_eq!(
            text(&std::fs::read(unit.join("stdout.log")).unwrap()),
            text(&output.stdout)
        );
        println!("matches nemo-speech diarize");
    }
}
