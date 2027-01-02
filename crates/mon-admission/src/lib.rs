//! The one admission gate shared by inference, recording, import, model work,
//! data operations and exit. The state, its lock and its owners stay private;
//! callers reserve through operations and hold the returned leases while the
//! real work runs. The application owns threads, events and observations.
use mon_core::operation::{self, Active, Decision, Kind, Request, Scope};
use mon_storage::storage::{meeting_access::MeetingWork, JobSnapshot, Storage};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Condvar,
};
use std::time::{Duration, Instant};

pub mod data_maintenance;
mod gate;
pub mod model_cleanup;
pub mod model_preparation;
#[cfg(feature = "test-support")]
pub mod test_support;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod model_deletion_tests;

#[derive(Default)]
struct State {
    busy: bool,
    wake: bool,
    recording_intent: bool,
    import_intent: bool,
    model_preparation: Option<std::sync::Arc<AtomicBool>>,
    model_download_resumable: bool,
    model_download_parked: bool,
    data_maintenance: Option<std::sync::Arc<AtomicBool>>,
    model_deletion: Option<std::sync::Arc<AtomicBool>>,
    model_cleanup: model_cleanup::Cleanup,
    meeting_deletions: std::collections::HashMap<String, std::sync::Arc<AtomicBool>>,
    export_intent: bool,
    export_owner: Option<std::sync::Arc<AtomicBool>>,
    storage_restart_required: bool,
    notice_writers: Vec<data_maintenance::NoticeWriter>,
}

impl State {
    fn admission(&self, request: Request<'_>, shutdown: bool) -> Decision {
        // Ordering also controls the first informative blocker returned to UI.
        let mut active = Vec::new();
        let mut global = |kind, enabled| {
            if enabled {
                active.push(Active {
                    kind,
                    scope: Scope::Global,
                });
            }
        };
        global(Kind::Shutdown, shutdown);
        global(Kind::Restart, self.storage_restart_required);
        global(Kind::GlobalMaintenance, self.data_maintenance.is_some());
        global(Kind::ModelDeletion, self.model_deletion.is_some());
        for meeting in self.meeting_deletions.keys() {
            active.push(Active {
                kind: Kind::MeetingDeletion,
                scope: Scope::Meeting(meeting),
            });
        }
        for (kind, enabled) in [
            (Kind::Recording, self.recording_intent),
            (Kind::Import, self.import_intent),
            (Kind::ModelPreparation, self.model_preparation.is_some()),
            (Kind::Export, self.export_intent),
        ] {
            if enabled {
                active.push(Active {
                    kind,
                    scope: Scope::Global,
                });
            }
        }
        for writer in &self.notice_writers {
            active.push(Active {
                kind: Kind::Notice,
                scope: writer
                    .meeting
                    .as_deref()
                    .map_or(Scope::Unscoped, Scope::Meeting),
            });
        }
        if self.busy {
            active.push(Active {
                kind: Kind::Worker,
                scope: Scope::Global,
            });
        }
        operation::decide(request, &active)
    }
    fn blocks_worker(&self) -> bool {
        !self
            .admission(Request::new(Kind::Worker, Scope::Global), false)
            .can_reserve()
    }

    fn cancel_model_preparation(&self) {
        if let Some(cancel) = &self.model_preparation {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    fn reserve_recording(&mut self) {
        self.recording_intent = true;
        if !self.model_download_resumable {
            self.cancel_model_preparation();
        }
    }

    fn cancel_model_deletion(&self) {
        if let Some(cancel) = &self.model_deletion {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    fn cancel_notice_writers(&self) {
        for writer in &self.notice_writers {
            writer.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// Why a recording was not admitted. Nothing was started in either case.
#[derive(Debug)]
pub enum RecordingRefusal {
    /// A model cleanup is running; `retired` is true for the cleanup of the
    /// models of an engine that has ended, which the screens name differently.
    ModelCleanupActive {
        retired: bool,
    },
    Refused(String),
}

#[derive(Default)]
pub struct Admission {
    state: std::sync::Arc<gate::Gate>,
    idle: std::sync::Arc<Condvar>,
    shutdown: std::sync::Arc<AtomicBool>,
    model_cleanup_disabled: AtomicBool,
    model_cleanup_suspended: AtomicBool,
}

/// The single background worker. The caller owns its thread.
impl Admission {
    /// Registers, once at startup, who learns that a screen's admission view
    /// (blocker, model cleanup, meeting deletion, restart) may have changed.
    /// It runs after the gate is released and must not block.
    pub fn on_change(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.state.on_change(notify);
    }

    /// Records a wake request. `true` means the caller must start the worker,
    /// which now owns the lane until `finish_worker`.
    pub fn request_worker(&self) -> Result<bool, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if state.blocks_worker() {
            if state.model_cleanup.active.is_some() {
                state.wake = true;
            }
            return Ok(false);
        }
        state.wake = true;
        if state.busy {
            return Ok(false);
        }
        state.busy = true;
        Ok(true)
    }

    pub fn finish_worker(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.busy = false;
            self.idle.notify_all();
        }
    }

    /// A wake request is pending and nothing currently keeps the worker out.
    pub fn worker_wake_due(&self) -> bool {
        self.state.lock().is_ok_and(|state| {
            state.wake && !state.blocks_worker() && !self.shutdown.load(Ordering::SeqCst)
        })
    }

    pub fn worker_blocked(&self) -> bool {
        self.state
            .lock()
            .map_or(true, |state| state.blocks_worker())
    }

    pub fn worker_may_run(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| !state.blocks_worker() && !self.shutdown.load(Ordering::SeqCst))
    }

    pub fn shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Takes the next job while holding admission, so no reservation can start
    /// between the check and the claim. `None` means the worker must stop.
    #[allow(clippy::type_complexity)]
    pub fn claim_inference_job(
        &self,
        storage: &Storage,
    ) -> Option<Result<Option<(JobSnapshot, MeetingWork)>, String>> {
        let Ok(mut state) = self.state.lock() else {
            return None;
        };
        if self.shutdown.load(Ordering::SeqCst) || state.blocks_worker() {
            return None;
        }
        state.wake = false;
        Some(storage.acquire_owned_inference_job())
    }

    /// `None` when the state can no longer be read.
    pub fn wake_pending(&self) -> Option<bool> {
        self.state.lock().ok().map(|state| state.wake)
    }
}

/// Recording and audio import.
impl Admission {
    /// Admits a recording and pauses stored jobs under the same lock. The
    /// caller must then wait with `wait_for_recording`.
    pub fn reserve_recording(&self, storage: &Storage) -> Result<(), RecordingRefusal> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RecordingRefusal::Refused("解析ロックを取得できません".into()))?;
        if let Some(job) = &state.model_cleanup.active {
            return Err(RecordingRefusal::ModelCleanupActive {
                retired: job.retired,
            });
        }
        if !state
            .admission(
                Request::new(Kind::Recording, Scope::Global),
                self.shutdown.load(Ordering::SeqCst),
            )
            .can_reserve()
        {
            return Err(RecordingRefusal::Refused(
                "録音開始・取り込み・バックアップ・復元・終了処理が進行中です".into(),
            ));
        }
        storage
            .request_pause_for_recording()
            .map_err(RecordingRefusal::Refused)?;
        state.reserve_recording();
        Ok(())
    }

    pub fn wait_for_recording(&self, timeout: Duration) -> Result<(), String> {
        self.wait_idle_inner(timeout, &|| false, false, true)
    }

    pub fn release_recording(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.recording_intent = false;
            self.idle.notify_all();
        }
    }

    /// Admits an audio import. `recording_active` is observed while admission
    /// is held. The caller must then wait with `wait_idle_cancellable`.
    pub fn reserve_import(
        &self,
        storage: &Storage,
        cancelled: &impl Fn() -> bool,
        recording_active: impl FnOnce() -> bool,
    ) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        if let Some(job) = &state.model_cleanup.active {
            return Err(model_cleanup::cleanup_blocks_import(job.retired));
        }
        if cancelled()
            || !state
                .admission(
                    Request::new(Kind::Import, Scope::Global),
                    self.shutdown.load(Ordering::SeqCst),
                )
                .can_reserve()
        {
            return Err(
                "録音開始・モデル準備・取り込み・バックアップ・復元・終了処理が進行中です".into(),
            );
        }
        if recording_active() {
            return Err("録音中は取り込めません".into());
        }
        storage.request_pause_for_recording()?;
        state.import_intent = true;
        Ok(())
    }

    pub fn release_import(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.import_intent = false;
        }
    }
}

/// Exit, restart and idle waiting.
impl Admission {
    /// Pauses stored jobs unless the source is preserved, cancels owned work
    /// and waits for it. A timeout reopens admission.
    pub fn shutdown_and_wait(
        &self,
        storage: &Storage,
        preserve_source: bool,
    ) -> Result<(), String> {
        {
            let state = self
                .state
                .lock()
                .map_err(|_| "解析ロックを取得できません")?;
            if !preserve_source && !storage.data_write_blocked() {
                storage.pause_for_exit()?;
            }
            self.request_shutdown(&state, true);
        }
        self.state.changed();
        let result = self.wait_idle_inner(Duration::from_secs(15), &|| false, true, false);
        if result.is_err() {
            // The app remains open on timeout. Jobs stay explicitly paused;
            // clear the exit gate so their eventual stop can be inspected/retried.
            self.shutdown.store(false, Ordering::SeqCst);
            self.state.changed();
        }
        result
    }

    // Seal admission before waiting for imports/data cleanup. This also closes
    // the previous export/start-recording race between exit checks and shutdown.
    /// Check and seal under the same admission lock: updates never cancel active work.
    pub fn begin_update_exit(&self) -> Result<(), String> {
        let state = self.state.lock().map_err(|_| "解析状態を取得できません")?;
        if state.busy
            || state.recording_intent
            || state.import_intent
            || state.model_preparation.is_some()
            || state.data_maintenance.is_some()
            || state.model_deletion.is_some()
            || !state.meeting_deletions.is_empty()
            || state.export_intent
            || state.export_owner.is_some()
            || !state.notice_writers.is_empty()
            || self.shutdown.load(Ordering::SeqCst)
            || state.storage_restart_required
        {
            return Err("録音・解析・保存などの処理が完了してから更新してください".into());
        }
        self.shutdown.store(true, Ordering::SeqCst);
        drop(state);
        self.state.changed();
        Ok(())
    }
    pub fn begin_exit(&self) -> Result<(), String> {
        self.begin_exit_inner(true)
    }
    pub fn seal_exit(&self) -> Result<(), String> {
        self.begin_exit_inner(false)
    }
    /// Whether the worker, and whether model preparation or cleanup, is active.
    pub fn close_activity(&self) -> Result<(bool, bool), String> {
        let state = self.state.lock().map_err(|_| "解析状態を取得できません")?;
        Ok((
            state.busy,
            state.model_preparation.is_some() || state.model_cleanup.active.is_some(),
        ))
    }
    /// Call while holding the recorder transition lock, which also owns exit
    /// admission. A save retry cannot start behind a successful exit check.
    pub fn require_not_exiting(&self) -> Result<(), String> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Err("終了処理中は録音の保存を再試行できません".into());
        }
        Ok(())
    }
    fn begin_exit_inner(&self, cancel_work: bool) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        if !state
            .admission(
                Request::new(Kind::Shutdown, Scope::Global),
                self.shutdown.load(Ordering::SeqCst),
            )
            .can_reserve()
        {
            return Err("書き出し・録音開始・終了処理が進行中です".into());
        }
        self.request_shutdown(&state, cancel_work);
        drop(state);
        self.state.changed();
        Ok(())
    }

    fn request_shutdown(&self, state: &State, cancel_work: bool) {
        self.shutdown.store(true, Ordering::SeqCst);
        state.cancel_notice_writers();
        if cancel_work {
            for cancel in state.meeting_deletions.values() {
                cancel.store(true, Ordering::SeqCst);
            }
            state.cancel_model_preparation();
            state.cancel_model_deletion();
            if let Some(cancel) = &state.data_maintenance {
                cancel.store(true, Ordering::SeqCst);
            }
        }
        self.idle.notify_all();
    }

    pub fn abort_shutdown(&self) {
        self.shutdown.store(false, Ordering::SeqCst);
        self.state.changed();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_idle(&self, timeout: Duration) -> Result<(), String> {
        self.wait_idle_cancellable(timeout, &|| false)
    }
    pub fn wait_idle_cancellable(
        &self,
        timeout: Duration,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), String> {
        self.wait_idle_inner(timeout, cancelled, false, false)
    }

    fn wait_idle_inner(
        &self,
        timeout: Duration,
        cancelled: &impl Fn() -> bool,
        include_notices: bool,
        allow_parked_download: bool,
    ) -> Result<(), String> {
        let started = Instant::now();
        let mut state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        while state.busy
            || !state.meeting_deletions.is_empty()
            || (state.model_preparation.is_some()
                && !(allow_parked_download && state.model_download_parked))
            || state.data_maintenance.is_some()
            || state.model_deletion.is_some()
            || (include_notices && !state.notice_writers.is_empty())
        {
            if cancelled() {
                return Err(mon_core::cancellation::ANALYSIS_STOP_WAIT.into());
            }
            let remaining = timeout
                .checked_sub(started.elapsed())
                .ok_or("解析・モデル準備・データ操作の安全な停止を待っています。完了後に再試行してください")?;
            state = state
                .wait_timeout(&self.idle, remaining.min(Duration::from_millis(100)))
                .map_err(|_| "解析の停止待ちに失敗しました")?;
        }
        if cancelled() {
            return Err(mon_core::cancellation::ANALYSIS_STOP_WAIT.into());
        }
        Ok(())
    }
}

/// Real transitions and observations for tests in other crates. None of these
/// creates, replaces or releases an owner behind the gate's back.
#[cfg(any(test, feature = "test-support"))]
impl Admission {
    /// Admits a recording through the same decision and transition as
    /// `reserve_recording`, without pausing the jobs of a storage.
    pub fn reserve_recording_for_test(&self) {
        let mut state = self.state.lock().unwrap();
        assert!(
            state.model_cleanup.active.is_none()
                && state
                    .admission(
                        Request::new(Kind::Recording, Scope::Global),
                        self.shutdown.load(Ordering::SeqCst),
                    )
                    .can_reserve(),
            "recording is not admitted"
        );
        state.reserve_recording();
    }

    /// The cancelling exit request of `shutdown_and_wait`, without its wait.
    pub fn request_shutdown_for_test(&self) {
        let state = self.state.lock().unwrap();
        self.request_shutdown(&state, true);
    }

    pub fn data_maintenance_held_for_test(&self) -> bool {
        self.state.lock().unwrap().data_maintenance.is_some()
    }
}
