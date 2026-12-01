use super::*;
use crate::job_history::ModelHistoryFixture;
use crate::model_download::{stage_http_fixture, DownloadControl};
use crate::model_download_recipe::{ArchiveMember, DownloadSource, Recipe};
use crate::model_inspection::{Engine, PackageFile, PackageManifest, Role, Target};
use crate::session::{RecordingPhase, SessionStore};
use mon_core::hash::sha256_hex;
use std::cell::Cell;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{atomic::AtomicUsize, mpsc};

const PREFIX: usize = 512;
const WAIT: Duration = Duration::from_secs(6);
const MODEL: &[u8] = &[42; 160_000];
const BIN: &[u8] = b"synthetic executable bytes";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Response {
    Resume,
    IgnoreRange,
    ChangedEtag,
    Corrupt,
    UserCancel,
    Exit,
}

fn fixture() -> (Recipe, Vec<u8>) {
    let mut archive = Vec::new();
    let files = [
        ("bin/engine", Role::Executable, BIN),
        ("model.bin", Role::Asr, MODEL),
    ]
    .into_iter()
    .map(|(path, role, bytes)| {
        let mut header = [0_u8; 512];
        header[..path.len()].copy_from_slice(path.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", bytes.len()).as_bytes());
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        let checksum: u64 = header.iter().map(|&b| u64::from(b)).sum();
        header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        archive.extend(header);
        archive.extend(bytes);
        archive.resize(archive.len().div_ceil(512) * 512, 0);
        PackageFile {
            relative_path: path.into(),
            role,
            expected_size: Some(bytes.len() as u64),
            expected_hash: Some(sha256_hex(bytes)),
        }
    })
    .collect::<Vec<_>>();
    archive.resize(archive.len() + 1024, 0);
    let sources = files
        .iter()
        .map(|file| DownloadSource {
            relative_path: file.relative_path.clone(),
            url: "https://fixture.invalid/archive".into(),
            archive: Some(ArchiveMember {
                format: "tar".into(),
                expected_size: archive.len() as u64,
                expected_hash: sha256_hex(&archive),
                member_path: file.relative_path.clone(),
            }),
        })
        .collect();
    (
        Recipe {
            schema_version: 4,
            manifest: PackageManifest {
                schema_version: 1,
                engine: Engine::Whisper,
                engine_version: "synthetic".into(),
                model_name: "合成モデル".into(),
                model_version: "1".into(),
                quantization: None,
                license_ref: "synthetic".into(),
                target: Target::current().unwrap(),
                files,
                backend: None,
            },
            sources,
        },
        archive,
    )
}

fn accept(listener: &TcpListener, requests: &AtomicUsize) -> (TcpStream, String) {
    let started = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && started.elapsed() < WAIT => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("合成 HTTP リクエストを待てませんでした: {e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_write_timeout(Some(WAIT)).unwrap();
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    while !request.ends_with(b"\r\n\r\n") {
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0 && request.len() + read <= 8192);
        request.extend_from_slice(&chunk[..read]);
    }
    requests.fetch_add(1, Ordering::SeqCst);
    (stream, String::from_utf8(request).unwrap())
}

fn send(stream: &mut TcpStream, status: &str, len: usize, etag: &str, extra: &str, body: &[u8]) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {len}\r\nETag: {etag}\r\n{extra}Connection: close\r\n\r\n");
    let _ = stream.write_all(body);
}

fn serve(
    listener: &TcpListener,
    requests: &AtomicUsize,
    body: &[u8],
    mode: Response,
    stopped: mpsc::Sender<()>,
) {
    const TAG: &str = "\"v1\"";
    let (mut first, request) = accept(listener, requests);
    assert!(!request.to_ascii_lowercase().contains("\r\nrange:"));
    send(&mut first, "200 OK", body.len(), TAG, "", &body[..PREFIX]);
    match first.read(&mut [0]) {
        Ok(0) => (),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
        result => panic!("一時停止後も取得元の接続が残っています: {result:?}"),
    }
    stopped.send(()).unwrap();
    if matches!(mode, Response::Exit | Response::UserCancel) {
        return;
    }
    let (mut second, request) = accept(listener, requests);
    let request = request.to_ascii_lowercase();
    assert!(request.contains(&format!("\r\nrange: bytes={PREFIX}-\r\n")));
    assert!(request.contains("\r\nif-range: \"v1\"\r\n"));
    let suffix = &body[PREFIX..];
    let range = format!(
        "Content-Range: bytes {PREFIX}-{}/{}\r\n",
        body.len() - 1,
        body.len()
    );
    match mode {
        Response::Resume => send(
            &mut second,
            "206 Partial Content",
            suffix.len(),
            TAG,
            &range,
            suffix,
        ),
        Response::IgnoreRange => send(&mut second, "200 OK", body.len(), TAG, "", body),
        Response::ChangedEtag => send(
            &mut second,
            "206 Partial Content",
            suffix.len(),
            "\"v2\"",
            &range,
            suffix,
        ),
        Response::Corrupt => {
            let mut corrupted = suffix.to_vec();
            corrupted[0] ^= 1;
            send(
                &mut second,
                "206 Partial Content",
                suffix.len(),
                TAG,
                &range,
                &corrupted,
            );
        }
        Response::Exit | Response::UserCancel => unreachable!(),
    }
    drop(second);
    if matches!(mode, Response::IgnoreRange | Response::ChangedEtag) {
        let (mut full, request) = accept(listener, requests);
        assert!(!request.to_ascii_lowercase().contains("\r\nrange:"));
        let mut current = body.to_vec();
        if mode == Response::ChangedEtag {
            current[0] ^= 1;
        }
        send(&mut full, "200 OK", current.len(), "\"v2\"", "", &current);
    }
}

fn len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

fn synthetic_model_download(mode: Response) {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("downloads");
    let history_root = base.join("history");
    let history = ModelHistoryFixture::new(history_root.clone());
    let id = uuid::Uuid::new_v4().to_string();
    let operation = root.join(&id);
    let partial = operation.join("archives").join("source-0.tar");
    let expanded = operation.join("payload").join("model.bin");
    let complete = operation.join("download-complete.json");
    let (recipe, archive) = fixture();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let requests = AtomicUsize::new(0);
    let controller = AnalysisController::default();
    let session = SessionStore::default();
    let user_cancelled = AtomicBool::new(false);
    let (progress_tx, initial) = mpsc::channel();
    let (pause_tx, pause) = mpsc::channel();
    let (stopped_tx, stopped) = mpsc::channel();

    std::thread::scope(|scope| {
        let server = scope.spawn(|| serve(&listener, &requests, &archive, mode, stopped_tx));
        let worker = scope.spawn(|| {
            let lease = controller
                .begin_preparation(false, false, &|| false, true)
                .unwrap();
            let phase = Cell::new(0);
            let complete_progress = Cell::new(0);
            let restarted = Cell::new(false);
            let paused_time = Cell::new(Duration::ZERO);
            let user_cancelled = || user_cancelled.load(Ordering::SeqCst);
            let cancelled = || user_cancelled() || lease.cancelled();
            let checkpoint = || {
                let n = len(&expanded);
                if mode == Response::Resume
                    && !cancelled()
                    && ((phase.get() == 0 && n > 0 && n < MODEL.len() as u64)
                        || (phase.get() == 1 && complete_progress.get() >= 2))
                {
                    phase.set(phase.get() + 1);
                    controller.state.lock().unwrap().reserve_recording();
                }
                if !lease.recording_requested() {
                    return cancelled();
                }
                let start = Instant::now();
                let cancelled = lease.download_checkpoint(&user_cancelled, &|parked| {
                    if parked {
                        pause_tx.send(phase.get()).unwrap();
                    }
                });
                paused_time.set(paused_time.get() + start.elapsed());
                cancelled
            };
            let control = DownloadControl {
                cancelled: &cancelled,
                pause_requested: &|| lease.recording_requested(),
                checkpoint: &checkpoint,
                paused_time: &|| paused_time.get(),
            };
            let result = history.run(&id, || {
                stage_http_fixture(
                    &root,
                    &id,
                    &recipe,
                    &origin,
                    &control,
                    &mut |received, total| {
                        if received == PREFIX as u64 {
                            progress_tx.send(()).unwrap();
                        }
                        if received == total {
                            complete_progress.set(complete_progress.get() + 1);
                        }
                        if received == 0 && lease.recording_requested() {
                            panic!("録音・保存中に取得が再開しました");
                        }
                        if received == 0
                            && len(&partial) == 0
                            && requests.load(Ordering::SeqCst) >= 2
                        {
                            restarted.set(true);
                        }
                    },
                )
            });
            (result, restarted.get())
        });

        struct ReleaseOnUnwind<'a>(&'a AnalysisController);
        impl Drop for ReleaseOnUnwind<'_> {
            fn drop(&mut self) {
                self.0.request_shutdown(&self.0.state.lock().unwrap(), true);
                self.0.release_recording();
            }
        }
        let _release = ReleaseOnUnwind(&controller);
        initial.recv_timeout(WAIT).unwrap();
        controller.state.lock().unwrap().reserve_recording();
        let phases = if mode == Response::Resume { 3 } else { 1 };
        for phase in 0..phases {
            assert_eq!(pause.recv_timeout(WAIT).unwrap(), phase);
            controller.wait_for_recording(WAIT).unwrap();
            assert!(controller.wait_idle(Duration::ZERO).is_err());
            assert!(controller
                .begin_model_preparation(false, false, &|| false)
                .is_err());
            assert!(controller
                .begin_model_deletion(false, false, &|| false)
                .is_err());
            if phase == 0 {
                stopped.recv_timeout(WAIT).unwrap();
                assert_eq!(len(&partial), PREFIX as u64);
                assert_eq!(len(&expanded), 0);
            }
            let before = (
                len(&partial),
                len(&expanded),
                requests.load(Ordering::SeqCst),
            );
            for recording_phase in [RecordingPhase::Recording, RecordingPhase::Saving] {
                session.update(|s| s.phase = recording_phase);
                assert!(session.snapshot().is_active());
                std::thread::sleep(Duration::from_millis(35));
                assert_eq!(
                    (
                        len(&partial),
                        len(&expanded),
                        requests.load(Ordering::SeqCst)
                    ),
                    before
                );
                assert!(!complete.exists());
            }
            if matches!(mode, Response::Exit | Response::UserCancel) {
                if mode == Response::Exit {
                    controller.request_shutdown(&controller.state.lock().unwrap(), true);
                } else {
                    user_cancelled.store(true, Ordering::SeqCst);
                }
                controller.wait_idle(WAIT).unwrap();
                assert_eq!(history.persisted_state(&history_root, &id), "interrupted");
                assert_eq!(std::fs::read(&partial).unwrap(), archive[..PREFIX]);
                assert!(operation.join("download-intent.json").is_file());
                assert!(!complete.exists());
            } else {
                // 正常保存と、救出・失敗処理を終えた場合のいずれも同じ境界で起こす。
                session.update(|s| {
                    s.phase = if phase == 1 {
                        RecordingPhase::Error
                    } else {
                        RecordingPhase::Idle
                    }
                });
                controller.release_recording();
            }
        }
        let (result, restarted) = worker.join().unwrap();
        server.join().unwrap();
        assert_eq!(
            restarted,
            matches!(mode, Response::IgnoreRange | Response::ChangedEtag)
        );
        match mode {
            Response::Resume | Response::IgnoreRange => {
                assert!(result.is_ok(), "{result:?}");
                assert_eq!(std::fs::read(&expanded).unwrap(), MODEL);
                assert!(complete.exists());
            }
            Response::ChangedEtag | Response::Corrupt => {
                assert!(result.err().unwrap().contains("SHA-256"));
                assert!(!expanded.exists());
                assert!(!complete.exists());
            }
            Response::Exit | Response::UserCancel => {
                assert!(result.err().unwrap().contains("中断"))
            }
        }
    });
    history.close();
    temp.close().unwrap();
}

#[test]
fn synthetic_model_download_resumes_only_after_capture_and_save_stop() {
    synthetic_model_download(Response::Resume);
}

#[test]
fn synthetic_model_download_restarts_when_range_is_ignored_or_the_entity_changes() {
    synthetic_model_download(Response::IgnoreRange);
    synthetic_model_download(Response::ChangedEtag);
}

#[test]
fn synthetic_model_download_rejects_corruption_and_preserves_shutdown_evidence() {
    synthetic_model_download(Response::Corrupt);
    synthetic_model_download(Response::Exit);
}

#[test]
fn synthetic_model_download_user_cancel_does_not_resume_after_save() {
    synthetic_model_download(Response::UserCancel);
}

#[test]
fn recording_deadline_still_requires_acknowledged_model_download_pause() {
    let controller = AnalysisController::default();
    let lease = controller
        .begin_preparation(false, false, &|| false, true)
        .unwrap();
    controller.state.lock().unwrap().reserve_recording();
    assert!(controller
        .wait_for_recording(Duration::from_millis(10))
        .is_err());
    controller.release_recording();
    assert!(!lease.recording_requested());
    assert!(!lease.cancelled());
    assert!(controller.wait_idle(Duration::ZERO).is_err());
    drop(lease);
    controller.wait_idle(Duration::ZERO).unwrap();
}
