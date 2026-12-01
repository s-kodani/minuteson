use super::*;
use serde_json::json;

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

#[cfg(unix)]
mod fixtures {
    use super::*;
    use std::{cell::Cell, os::unix::fs::PermissionsExt};

    const SCRIPT: &str = r#"#!/usr/bin/python3
import json,os,pathlib,sys,time
init=json.loads(sys.stdin.readline())
i=init['attemptId']
fault=pathlib.Path(sys.argv[0]).name
print(json.dumps([os.getpid(), os.getcwd()]), file=sys.stderr, flush=True)
def emit(op, **fields):
 print(json.dumps(dict(protocol=1,attemptId=i,op=op)|fields),flush=True)
emit('ready',capability='wrong' if fault=='capability' else 'whisper_whole_input_v1',resultSchemaVersion=1)
req=json.loads(sys.stdin.readline())
assert req['op']=='infer' and req['attemptId']==i and 'prompt' not in req and 'offset' not in req
assert pathlib.Path(req['inputPath']).is_absolute() and pathlib.Path(req['modelPath']).is_absolute()
emit('progress',phase='loadingModel')
if fault in ('cooperate','unresponsive','late'):
 cancel=json.loads(sys.stdin.readline())
 assert cancel==dict(protocol=1,attemptId=i,op='cancel')
 if fault=='unresponsive': time.sleep(60)
 if fault=='late': emit('finished',consumedInputFrames=16000,outputBytes=1,backend='cpu')
 else: emit('cancelled')
 sys.stdin.read()
 sys.exit(0)
emit('backendReady',backend='metal' if fault=='backend' else 'cpu')
emit('progress',phase='readingAudio',readFrames=0)
emit('progress',phase='readingAudio',readFrames=req['inputFrames'])
emit('progress',phase='preprocessing')
if fault=='stale':
 print(json.dumps(dict(protocol=1,attemptId='00000000-0000-0000-0000-000000000000',op='progress',phase='decoding',percent=0)),flush=True)
if fault=='backwards':
 emit('progress',phase='decoding',percent=10)
 emit('progress',phase='decoding',percent=5)
if fault=='truncated': sys.exit(0)
result=dict(schemaVersion=1,attemptId=i,inputFrames=16000,backend='cpu',
 segments=[dict(startUs=-1 if fault=='timestamp' else 500000,endUs=1500000,text='確認')])
data=json.dumps(result).encode()
if fault=='link':
 pathlib.Path('extra.json').write_bytes(data)
 os.link('extra.json','result.json')
else: pathlib.Path('result.json').write_bytes(data)
emit('finished',consumedInputFrames=16000,outputBytes=len(data)+(fault=='size'),backend='cpu')
if fault=='duplicate':
 emit('finished',consumedInputFrames=16000,outputBytes=len(data),backend='cpu')
sys.stdin.read()
sys.exit(2 if fault=='exit' else 0)
"#;

    fn run_fixture(fault: &str) -> (Result<Option<ResultFile>, String>, Duration) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let worker = root.join(fault);
        std::fs::write(&worker, SCRIPT).unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
        let model = root.join("model");
        std::fs::write(&model, b"model").unwrap();
        let audio = root.join("audio.wav");
        let mut wav = crate::audio::wave::header(16_000).unwrap();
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
        let (pid, result_directory): (i32, std::path::PathBuf) =
            serde_json::from_str(log.lines().next().expect("missing worker observation")).unwrap();
        assert_ne!(result_directory, directory);
        assert!(!result_directory.exists(), "一時ディレクトリが残っています");
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "子プロセスが残っています");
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
    let frames = crate::audio::wave::inspect(&mut wave, audio.size)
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
