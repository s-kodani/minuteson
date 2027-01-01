//! One explicit, meeting-free capture test. Read-only reconciliation never
//! replays start; cancellation remains busy until the owned process exits.
//! The desktop connects playback, window admission and change notifications.
mod files;
#[cfg(target_os = "macos")]
mod journal;
#[cfg(windows)]
#[path = "capture_test/journal_windows.rs"]
mod journal;
#[cfg(any(target_os = "macos", windows))]
mod records;
pub mod recovery;
#[cfg(test)]
mod tests;
use crate::capture_process::capture_backend;
use crate::capture_scope::CaptureScope;
use crate::import_state;
pub use files::Ready;
use mon_media::input_levels;
use mon_storage::playback::{PlaybackInfo, PlaybackPreparations, PlaybackStore};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportExpectation {
    pub token: Option<String>,
    pub revision: u64,
    pub busy: bool,
}
impl ImportExpectation {
    pub fn require(&self, current: &import_state::Snapshot) -> Result<(), String> {
        if self.revision > 9_007_199_254_740_991
            || self
                .token
                .as_ref()
                .is_some_and(|t| !input_levels::valid_owner(t))
            || current.recording_blocked
            || current.token != self.token
            || (!self.busy && (current.revision != self.revision || current.busy))
        {
            return Err(
                "確認した取り込み状態が変更されています。別の取り込みには取消を送っていません"
                    .into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Request {
    pub run_id: String,
    pub microphone_uid: String,
    pub capture_scope: CaptureScope,
    pub expected_import: ImportExpectation,
}
impl Request {
    fn validate(&self) -> Result<(), String> {
        if !input_levels::valid_owner(&self.run_id)
            || !mon_storage::storage::valid_microphone_uid(&self.microphone_uid)
        {
            return Err("録音前テストのIDまたはマイクが不正です".into());
        }
        self.capture_scope.validate()
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    schema_version: u8,
    revision: u64,
    run_id: String,
    phase: String,
    busy: bool,
    microphone_uid: String,
    microphone_name: Option<String>,
    capture_scope: CaptureScope,
    application_name: Option<String>,
    microphone: Option<files::TrackInfo>,
    system: Option<files::TrackInfo>,
    cleanup_pending: bool,
    error_message: Option<String>,
}
struct Run {
    request: Request,
    snapshot: Snapshot,
    cancelled: Arc<AtomicBool>,
    task_done: bool,
    directory: Option<Arc<files::TestDirectory>>,
    child: Option<Arc<Probe>>,
    ready: Option<files::Ready>,
    // The helper's live levels, read from its standard output once launched.
    levels: Option<Arc<input_levels::LevelFeed>>,
    playback_tokens: Vec<String>,
}
impl Snapshot {
    pub fn is_busy(&self) -> bool {
        self.busy
    }
}
#[derive(Default)]
struct State {
    current: Option<Run>,
    used: HashSet<String>,
    closing: bool,
    ownership: recovery::Ownership,
}
#[derive(Default)]
pub struct CaptureTests(Mutex<State>);
struct Probe(Mutex<Child>);
/// The running helper and its private directory, between launch and verification.
pub struct Session {
    directory: Arc<files::TestDirectory>,
    child: Arc<Probe>,
}
impl Probe {
    #[cfg(windows)]
    fn failure_detail(&self) -> Option<String> {
        use std::{io::Read, os::windows::io::AsRawHandle};
        let mut child = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pipe = child.stderr.as_mut()?;
        let mut available = 0;
        // Only consume bytes already in the pipe. An inherited writer must
        // never make cancellation or error reporting wait indefinitely.
        if unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                pipe.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        } == 0
            || available == 0
        {
            return None;
        }
        let mut bytes = vec![
            0;
            (available as usize).min(
                mon_native::process::Purpose::CaptureTest
                    .policy()
                    .stderr_bytes as usize
            )
        ];
        let count = pipe.read(&mut bytes).ok()?;
        let text = String::from_utf8_lossy(&bytes[..count]);
        let detail = text.trim();
        (!detail.is_empty()).then(|| detail.to_owned())
    }
    fn exited(&self) -> Result<Option<std::process::ExitStatus>, String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .map_err(|e| e.to_string())
    }
    fn terminate(&self) -> Result<(), String> {
        let mut child = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if child.try_wait().map_err(|e| e.to_string())?.is_none() {
            child.kill().map_err(|e| e.to_string())?;
        }
        child.wait().map(|_| ()).map_err(|e| e.to_string())
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}
fn command(
    binary: &std::path::Path,
    directory: &std::path::Path,
    request: &Request,
) -> Result<Command, String> {
    command_for(
        binary,
        directory,
        request,
        "mon-five-second-test",
        std::process::id(),
    )
}
fn command_for(
    binary: &std::path::Path,
    directory: &std::path::Path,
    request: &Request,
    scenario: &str,
    parent_pid: u32,
) -> Result<Command, String> {
    request.validate()?;
    let mut command = Command::new(binary);
    mon_native::process::configure(&mut command, mon_native::process::Purpose::CaptureTest);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
        .arg("--capture-format")
        .arg("wav-v1")
        .arg("--output")
        .arg(directory)
        .arg("--mode")
        .arg(&request.capture_scope.mode)
        .arg("--backend")
        .arg(capture_backend())
        .arg("--scenario")
        .arg(scenario)
        .arg("--stop-on-file")
        .arg("--parent-pid")
        .arg(parent_pid.to_string())
        .arg("--microphone-uid")
        .arg(&request.microphone_uid)
        .arg("--five-second-test")
        .arg(&request.run_id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.stderr(Stdio::piped());
    if let Some(identity) = &request.capture_scope.application {
        command
            .arg("--pid")
            .arg(identity.pid.to_string())
            .arg("--application-identity")
            .arg(serde_json::to_string(identity).map_err(|e| e.to_string())?);
    }
    Ok(command)
}
#[cfg(any(target_os = "macos", windows))]
fn owned_command(
    binary: &Path,
    directory: &files::TestDirectory,
    request: &Request,
) -> Result<Command, String> {
    with_lease(command(binary, &directory.path, request)?, directory)
}
#[cfg(any(target_os = "macos", windows))]
fn with_lease(mut launch: Command, directory: &files::TestDirectory) -> Result<Command, String> {
    let descriptor = directory.inherit_lease(&mut launch)?;
    #[cfg(target_os = "macos")]
    launch
        .arg("--capture-test-lease-fd")
        .arg(descriptor.to_string());
    #[cfg(windows)]
    {
        let _ = descriptor;
        launch.arg("--capture-test-lease-stdin").arg("1");
    }
    Ok(launch)
}
impl CaptureTests {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>, String> {
        self.0
            .lock()
            .map_err(|_| "録音前テストの状態を取得できません".into())
    }
    pub fn snapshot(&self, expected: Option<&str>) -> Result<Option<Snapshot>, String> {
        let state = self.lock()?;
        if expected.is_some_and(|id| {
            state
                .current
                .as_ref()
                .is_none_or(|r| r.request.run_id != id)
        }) {
            return Err("指定した録音前テストはありません。開始は再送していません".into());
        }
        Ok(state.current.as_ref().map(|r| r.snapshot.clone()))
    }
    pub fn require_empty(&self) -> Result<(), String> {
        let state = self.lock()?;
        state.ownership.require_clear()?;
        if state.closing {
            return Err("アプリの終了処理が進行中です".into());
        }
        if state.current.is_some() {
            return Err("5秒録音テストがまだ終了していません。テスト画面を閉じてから、もう一度操作してください。テスト音声は自動で削除されます。".into());
        }
        Ok(())
    }
    // Caller holds RecorderController's transition lock, the same lock used
    // by start. Retiring an absent ID prevents an already queued start from
    // appearing after the UI has confirmed absence and allowed exit/retry.
    pub fn reconcile_start(&self, id: &str) -> Result<Option<Snapshot>, String> {
        if !input_levels::valid_owner(id) {
            return Err("録音前テストの開始IDが不正です".into());
        }
        let mut state = self.lock()?;
        if state.closing {
            return Err("アプリの終了処理が進行中です".into());
        }
        if let Some(run) = &state.current {
            if run.request.run_id != id {
                return Err("別の録音前テストが残っています".into());
            }
            return Ok(Some(run.snapshot.clone()));
        }
        if !state.used.contains(id) && state.used.len() >= 4096 {
            return Err("録音前テストの開始IDの上限に達しました".into());
        }
        state.used.insert(id.to_string());
        Ok(None)
    }
    pub fn seal_exit(&self) -> Result<(), String> {
        let mut state = self.lock()?;
        if state.current.is_some() || state.closing || state.ownership.checking() {
            return Err("録音前テストの解放または終了処理が未完了です".into());
        }
        state.closing = true;
        Ok(())
    }
    pub fn require_exit_ready(&self) -> Result<(), String> {
        let state = self.lock()?;
        if state.current.is_some() || state.closing || state.ownership.checking() {
            return Err("テストまたは回復処理が進行中です。停止・確認後に終了してください".into());
        }
        // Attention means retain the journal and audio, not erase them to exit.
        // The next startup must still check the inherited helper's live lease.
        Ok(())
    }
    pub fn abort_exit(&self) -> Result<(), String> {
        self.lock()?.closing = false;
        Ok(())
    }
    pub fn reserve(&self, request: Request) -> Result<Snapshot, String> {
        request.validate()?;
        let mut state = self.lock()?;
        state.ownership.require_clear()?;
        if state.closing
            || state.current.is_some()
            || state.used.contains(&request.run_id)
            || state.used.len() >= 4096
        {
            return Err(
                "別のテストが残っているか、同じ開始IDは受付済みです。開始は再送していません".into(),
            );
        }
        let snapshot = Snapshot {
            schema_version: 1,
            revision: 1,
            run_id: request.run_id.clone(),
            phase: "preparing".into(),
            busy: true,
            microphone_uid: request.microphone_uid.clone(),
            microphone_name: None,
            capture_scope: request.capture_scope.clone(),
            application_name: None,
            microphone: None,
            system: None,
            cleanup_pending: false,
            error_message: None,
        };
        state.used.insert(request.run_id.clone());
        state.current = Some(Run {
            request,
            snapshot: snapshot.clone(),
            cancelled: Arc::new(AtomicBool::new(false)),
            task_done: false,
            directory: None,
            child: None,
            ready: None,
            levels: None,
            playback_tokens: vec![],
        });
        Ok(snapshot)
    }
    pub fn release_for_startup_reset(&self) -> Result<(), String> {
        let mut state = self.lock()?;
        if state.current.is_some() {
            return Err("録音前テストが実行中です。初期化を開始できません".into());
        }
        state.ownership.release_for_startup_reset()?;
        state.closing = true;
        Ok(())
    }
    pub fn recovery_snapshot(&self) -> Result<recovery::Snapshot, String> {
        Ok(self.lock()?.ownership.snapshot())
    }
    pub fn recovery_blocked(&self) -> bool {
        self.lock().map_or(true, |state| state.ownership.blocked())
    }
    pub fn configure_recovery(&self, root: &Path) -> Result<(), String> {
        self.lock()?.ownership.configure(root)
    }
    pub fn recovery_attention(&self, error: String) -> Result<(), String> {
        self.lock()?.ownership.attention(error);
        Ok(())
    }
    /// The attention revision the background collector may retry while no
    /// test or exit is in progress.
    pub fn idle_recovery_retry(&self) -> Option<u64> {
        self.lock().ok().and_then(|state| {
            (!state.closing && state.current.is_none())
                .then(|| state.ownership.retry_revision())
                .flatten()
        })
    }
    /// Caller holds RecorderController's transition lock.
    pub fn reconcile_recovery(
        &self,
        expected_revision: Option<u64>,
    ) -> Result<recovery::Snapshot, String> {
        let mut state = self.lock()?;
        if state.current.is_some() || state.closing {
            return Err(
                "現在のテストまたは終了処理があります。以前の音声の回収は開始していません".into(),
            );
        }
        if let Some(revision) = expected_revision {
            state.ownership.require_retry(revision)?;
        }
        Ok(state.ownership.reconcile())
    }
    /// Returns the new revision for the caller to publish after the lock.
    fn update(&self, id: &str, action: impl FnOnce(&mut Run)) -> Result<Snapshot, String> {
        let mut state = self.lock()?;
        let run = state
            .current
            .as_mut()
            .filter(|r| r.request.run_id == id)
            .ok_or("録音前テストの所有が変更されています")?;
        action(run);
        run.snapshot.revision += 1;
        Ok(run.snapshot.clone())
    }
    /// A reserved test that never started its worker ends as an owned error.
    pub fn reject(&self, id: &str, error: String) -> Result<Snapshot, String> {
        self.update(id, |run| {
            run.task_done = true;
            run.snapshot.busy = false;
            run.snapshot.phase = "error".into();
            run.snapshot.error_message = Some(error);
        })
    }
    pub fn cancellation(&self) -> Option<Arc<AtomicBool>> {
        self.lock()
            .ok()
            .and_then(|s| s.current.as_ref().map(|r| r.cancelled.clone()))
    }
    /// Allocate the private directory and start the verified helper in it.
    /// Caller holds RecorderController's transition lock.
    pub fn launch(
        &self,
        request: &Request,
        binary: &Path,
        microphone_name: Option<String>,
        application_name: Option<String>,
        cancel: &AtomicBool,
        changed: &impl Fn(Snapshot),
    ) -> Result<Session, String> {
        let id = &request.run_id;
        let cancelled = || cancel.load(Ordering::Acquire);
        #[cfg(any(target_os = "macos", windows))]
        let directory = Arc::new(self.lock()?.ownership.allocate(request.clone())?);
        #[cfg(not(any(target_os = "macos", windows)))]
        let directory = Arc::new(files::TestDirectory::new()?);
        changed(self.update(id, |run| {
            run.directory = Some(directory.clone());
            run.snapshot.microphone_name = microphone_name;
            run.snapshot.application_name = application_name;
        })?);
        if cancelled() {
            return Err("録音前テストを取り消しました".into());
        }
        #[cfg(any(target_os = "macos", windows))]
        let mut launch = owned_command(binary, &directory, request)?;
        #[cfg(not(any(target_os = "macos", windows)))]
        let mut launch = command(binary, &directory.path, request)?;
        // Only this launch reads the helper's standard output (its live levels);
        // other callers of `command` leave it closed.
        launch.stdout(Stdio::piped());
        let feed = input_levels::LevelFeed::new(id)?;
        let spawned = launch.spawn().map_err(|e| e.to_string());
        // The command's pre_exec closure owns a duplicate. Release
        // it before any collector tests whether the helper exited.
        drop(launch);
        let mut spawned = spawned?;
        if let Some(stdout) = spawned.stdout.take() {
            let reader = feed.clone();
            let started = std::thread::Builder::new()
                .name("mon-capture-test-levels".into())
                .spawn(move || reader.pump(stdout));
            if let Err(error) = started {
                let _ = spawned.kill();
                let _ = spawned.wait();
                return Err(error.to_string());
            }
        }
        let child = Arc::new(Probe(Mutex::new(spawned)));
        changed(self.update(id, |run| {
            run.child = Some(child.clone());
            run.levels = Some(feed.clone());
        })?);
        Ok(Session { directory, child })
    }
    /// Wait for the helper to finish saving, then verify the private audio.
    pub fn capture(
        &self,
        request: &Request,
        session: &Session,
        cancel: &AtomicBool,
        changed: &impl Fn(Snapshot),
    ) -> Result<Ready, String> {
        let id = &request.run_id;
        let cancelled = || cancel.load(Ordering::Acquire);
        watch(
            &session.directory,
            &session.child,
            request,
            cancel,
            Duration::from_secs(90),
            || {
                self.update(id, |run| {
                    if !run.cancelled.load(Ordering::Acquire) && run.snapshot.phase == "preparing" {
                        run.snapshot.phase = "recording".into();
                    }
                })
                .map(changed)
            },
        )?;
        changed(self.update(id, |run| {
            run.child = None;
            if !cancelled() {
                run.snapshot.phase = "checking".into();
            }
        })?);
        if cancelled() {
            return Err("録音前テストを取り消しました".into());
        }
        files::verify(&session.directory, request, &cancelled)
    }
    /// Release process ownership before marking a cancellation terminal,
    /// including error/unwind paths and failed writes of the stop request.
    pub fn release_helper(&self, id: &str, changed: &impl Fn(Snapshot)) {
        let child = self
            .lock()
            .ok()
            .and_then(|s| s.current.as_ref().and_then(|r| r.child.clone()));
        if let Some(child) = child {
            // Never surrender the process handle or recording priority merely
            // because kill/wait failed once. Keep the worker and owner alive,
            // expose the unresolved stop, and retry confirmation of exit.
            reap_until_confirmed(
                || child.terminate(),
                |error| {
                    let _ = self
                        .update(id, |run| {
                            run.cancelled.store(true, Ordering::Release);
                            run.snapshot.phase = "cancelling".into();
                            run.snapshot.error_message = Some(format!(
                                "取得プロセスの終了確認を再試行しています。録音は開始できません: {error}"
                            ));
                        })
                        .map(changed);
                },
                || std::thread::sleep(Duration::from_secs(1)),
            );
        }
    }
    /// Caller holds RecorderController's transition lock.
    pub fn finish(
        &self,
        id: &str,
        result: Result<Ready, String>,
        cancel: &AtomicBool,
    ) -> Result<Snapshot, String> {
        let cancelled = || cancel.load(Ordering::Acquire);
        self.update(id, |run| {
            if let Some(directory) = &run.directory {
                directory.release_parent_lease();
            }
            run.child = None;
            run.task_done = true;
            run.snapshot.busy = false;
            match result {
                Ok(ready) if !cancelled() => {
                    run.snapshot.phase = "ready".into();
                    run.snapshot.microphone =
                        ready.microphone.as_ref().map(|track| track.info.clone());
                    run.snapshot.system = ready.system.as_ref().map(|track| track.info.clone());
                    run.ready = Some(ready);
                }
                other => {
                    run.snapshot.phase = if cancelled() { "cancelled" } else { "error" }.into();
                    run.snapshot.error_message = terminal_error(other.err(), cancelled());
                    if let Some(directory) = &run.directory {
                        match directory.cleanup() {
                            Ok(()) => run.directory = None,
                            Err(error) => {
                                run.snapshot.cleanup_pending = true;
                                let primary = run.snapshot.error_message.take().unwrap_or_default();
                                run.snapshot.error_message = Some(format!(
                                    "{primary} / 一時音声の回収が未完了です: {error}"
                                ));
                            }
                        }
                    }
                }
            }
        })
    }
    pub fn cancel(&self, id: &str, changed: &impl Fn(Snapshot)) -> Result<Snapshot, String> {
        changed(self.update(id, |run| {
            if !run.task_done {
                run.cancelled.store(true, Ordering::Release);
                run.snapshot.phase = "cancelling".into();
            }
        })?);
        self.snapshot(Some(id))?
            .ok_or("録音前テストがありません".into())
    }
    /// Caller holds RecorderController's transition lock.
    pub fn discard(&self, playback: &PlaybackStore, id: &str) -> Result<(), String> {
        let mut state = self.lock()?;
        let run = state
            .current
            .as_mut()
            .filter(|r| r.request.run_id == id)
            .ok_or("破棄対象のテストが変更されています")?;
        if !run.task_done || run.child.is_some() {
            return Err("テストの停止・検証が終わってから一時音声を閉じてください".into());
        }
        for token in &run.playback_tokens {
            playback.close(token)?;
        }
        run.playback_tokens.clear();
        if let Some(directory) = &run.directory {
            directory.cleanup()?;
        }
        state.current = None;
        Ok(())
    }
    pub fn levels(&self, id: &str) -> Result<input_levels::InputLevels, String> {
        let mut state = self.lock()?;
        let run = state
            .current
            .as_mut()
            .filter(|r| r.request.run_id == id)
            .ok_or("入力確認するテストが変更されています")?;
        if run.cancelled.load(Ordering::Acquire)
            || !matches!(run.snapshot.phase.as_str(), "preparing" | "recording")
        {
            return Err("入力確認のテストは停止しています".into());
        }
        let child = run.child.as_ref().ok_or("テスト入力の初期化待ちです")?;
        if run.directory.is_none() {
            return Err("テストの保存先がありません".into());
        }
        if child.exited()?.is_some() {
            return Err("テストの取得プロセスは終了しました".into());
        }
        let report = run
            .levels
            .as_ref()
            .ok_or("テスト入力の初期化待ちです")?
            .latest()?;
        if child.exited()?.is_some() || run.cancelled.load(Ordering::Acquire) {
            return Err("入力確認中にテストが停止しました".into());
        }
        Ok(report)
    }
    pub fn prepare_playback(
        &self,
        preparations: &PlaybackPreparations,
        playback: &PlaybackStore,
        id: &str,
        kind: &str,
        preparation_id: &str,
    ) -> Result<PlaybackInfo, String> {
        let guard = preparations.claim(preparation_id)?;
        let mut state = self.lock()?;
        let run = state
            .current
            .as_mut()
            .filter(|r| r.request.run_id == id)
            .ok_or("再生するテストが変更されています")?;
        if run.playback_tokens.len() >= 128 {
            return Err(
                "テストの未確認の再生が多すぎます。一時音声を閉じて再確認してください".into(),
            );
        }
        if !run.task_done || run.snapshot.phase != "ready" || run.cancelled.load(Ordering::Acquire)
        {
            return Err("停止・検証済みのテスト音声だけを再生できます".into());
        }
        let ready = run.ready.as_ref().ok_or("検証済み音声がありません")?;
        let track = match kind {
            "mic" => ready.microphone.as_ref().ok_or(
                "マイク音声は未受信のため再生できません。マイクを確認して再テストしてください",
            )?,
            "system" => ready
                .system
                .as_ref()
                .ok_or("PC音声は未受信のため再生できません。音声を再生して再テストしてください")?,
            _ => return Err("テストの再生トラックが不正です".into()),
        };
        let audio = track.playback(
            run.directory
                .as_ref()
                .ok_or("テスト音声の保存先がありません")?,
            kind,
            &|| guard.cancelled(),
        )?;
        let info = guard.publish(|| playback.insert(audio))?;
        run.playback_tokens.push(info.token.clone());
        Ok(info)
    }
    pub fn release_playback(&self, token: &str) -> Result<(), String> {
        if let Some(run) = self.lock()?.current.as_mut() {
            run.playback_tokens.retain(|owned| owned != token);
        }
        Ok(())
    }
}
fn reap_until_confirmed(
    mut terminate: impl FnMut() -> Result<(), String>,
    mut unresolved: impl FnMut(String),
    mut retry_wait: impl FnMut(),
) {
    while let Err(error) = terminate() {
        unresolved(error);
        retry_wait();
    }
}
fn watch(
    directory: &files::TestDirectory,
    child: &Probe,
    request: &Request,
    cancel: &AtomicBool,
    timeout: Duration,
    recording: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut stopping: Option<Instant> = None;
    let mut reported = false;
    loop {
        if let Some(status) = child.exited()? {
            if !cancel.load(Ordering::Acquire) {
                if let Some(manifest) = directory.manifest()? {
                    if let Some(reason) = manifest.failure(request)? {
                        return Err(reason);
                    }
                }
            }
            if status.success() && !cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if cancel.load(Ordering::Acquire) {
                return Err("録音前テストを取り消しました".into());
            }
            #[cfg(windows)]
            if let Some(reason) = child.failure_detail() {
                return Err(format!(
                    "録音前テストを開始・保存できませんでした: {reason}"
                ));
            }
            return Err("テストを取り消したか、録音ヘルパーが保存を完了できませんでした".into());
        }
        if cancel.load(Ordering::Acquire) && stopping.is_none() {
            directory.request_stop()?;
            stopping = Some(Instant::now());
        }
        if started.elapsed() > timeout
            || stopping.is_some_and(|t| t.elapsed() > Duration::from_secs(10))
        {
            child.terminate()?;
            return Err(
                "テストの初期化または停止が時間上限を超えました。取得プロセスは終了しました".into(),
            );
        }
        if let Some(manifest) = directory.manifest()? {
            if let Some(reason) = manifest.failure(request)? {
                return Err(reason);
            }
            manifest.require_owner(request)?;
            if manifest.state == "recording" && !reported && !cancel.load(Ordering::Acquire) {
                recording()?;
                reported = true;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// Cancellation is an expected outcome. Keep unrelated failures (including stop
// timeouts) visible, and append cleanup failures separately at the call site.
fn terminal_error(error: Option<String>, cancelled: bool) -> Option<String> {
    error.filter(|message| {
        !cancelled
            || !matches!(
                message.as_str(),
                "録音前テストを取り消しました"
                    | "テストの音声検証を取り消しました"
                    | "音声ファイルの照合を中断しました"
                    | "録音音声の照合を中断しました"
                    | "FLAC音声処理を中断しました"
            )
    })
}

#[cfg(test)]
mod cancellation_tests {
    use super::terminal_error;

    #[test]
    fn normal_cancellation_has_no_error() {
        for message in [
            "録音前テストを取り消しました",
            "テストの音声検証を取り消しました",
            "音声ファイルの照合を中断しました",
            "録音音声の照合を中断しました",
            "FLAC音声処理を中断しました",
        ] {
            assert_eq!(terminal_error(Some(message.into()), true), None);
            assert_eq!(
                terminal_error(Some(message.into()), false),
                Some(message.into())
            );
        }
        assert_eq!(terminal_error(None, true), None);
    }

    #[test]
    fn cancellation_preserves_real_failures() {
        let message = "テストの初期化または停止が時間上限を超えました。取得プロセスは終了しました";
        assert_eq!(
            terminal_error(Some(message.into()), true),
            Some(message.into())
        );
    }
}
