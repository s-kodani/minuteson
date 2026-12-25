//! Recording save state and recovery execution.
use crate::session::{RecordingPhase, RecordingSnapshot};
use mon_core::observation::Progress;
use mon_storage::storage::Storage;
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};

pub use mon_storage::recording_recovery::Item;
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub run_id: String,
    pub revision: u64,
    pub phase: String,
    pub origin: String,
    pub target_session_id: Option<String>,
    pub items: Vec<Item>,
    pub error: Option<String>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            run_id: uuid::Uuid::new_v4().to_string(),
            revision: 0,
            phase: "idle".into(),
            origin: "startup".into(),
            target_session_id: None,
            items: vec![],
            error: None,
        }
    }
}
type Released = Box<dyn Fn(Snapshot) + Send + Sync>;

#[derive(Default)]
struct State {
    snapshot: Mutex<Snapshot>,
    reserved: AtomicBool,
    /// 通知先は状態を持ち替えないため、パニックを越えて参照してよい。
    released: std::panic::AssertUnwindSafe<OnceLock<Released>>,
}

#[derive(Default)]
pub struct Recovery(Arc<State>);

pub struct Reservation(Arc<State>);
impl Reservation {
    pub fn execute(
        &mut self,
        request: SaveRequest<'_>,
        storage: &Storage,
        events: &Events<'_>,
    ) -> Result<(), String> {
        Recovery(self.0.clone()).execute(request, storage, events)
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut snapshot = self.0.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        self.0.reserved.store(false, Ordering::Release);
        // Readers may have observed terminal items while the worker still
        // owned its reservation. Publish a newer version once it truly ends.
        if snapshot.phase == "completed" {
            snapshot.revision += 1;
            let released = snapshot.clone();
            drop(snapshot);
            if let Some(notify) = self.0.released.get() {
                notify(released);
            }
        }
    }
}
impl Recovery {
    /// 保存の予約が終わって状態が「完了」に変わったことの通知先を、起動時に1回だけ登録する。
    pub fn on_release(&self, notify: impl Fn(Snapshot) + Send + Sync + 'static) {
        let _ = self.0.released.set(Box::new(notify));
    }
    pub fn reserve(&self) -> Result<Reservation, String> {
        self.0
            .reserved
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "音声の保存処理が進行中です".to_string())?;
        Ok(Reservation(self.0.clone()))
    }
    pub fn snapshot(&self) -> Snapshot {
        let current = self.0.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let mut snapshot = current.clone();
        if self.0.reserved.load(Ordering::Acquire) && snapshot.phase == "completed" {
            snapshot.phase = "running".into();
        }
        snapshot
    }
    pub fn busy(&self) -> bool {
        self.0.reserved.load(Ordering::Acquire)
            || matches!(self.snapshot().phase.as_str(), "scanning" | "running")
    }
    pub fn startup_progress(&self) -> Option<Progress> {
        let snapshot = self.0.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        if snapshot.origin != "startup" || snapshot.phase != "running" {
            return None;
        }
        snapshot
            .items
            .iter()
            .find(|item| item.phase == "running")
            .map(|item| {
                item.progress.clone().unwrap_or_else(|| Progress {
                    stage: "preparing".into(),
                    completed: 0,
                    total: None,
                    unit: "files",
                })
            })
    }
    pub fn update_with_history(
        &self,
        change: impl FnOnce(&mut Snapshot),
        history: impl FnOnce(&Snapshot, &Snapshot),
    ) -> Snapshot {
        let mut current = self.0.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        let previous = current.clone();
        change(&mut current);
        current.revision += 1;
        // Keep the history write ordered with the state revision.
        history(&previous, &current);
        current.clone()
    }

    #[cfg(test)]
    fn update(&self, change: impl FnOnce(&mut Snapshot)) -> Snapshot {
        self.update_with_history(change, |_, _| {})
    }

    pub fn require_exit_ready(
        &self,
        expected: Option<&RecordingSaveExpectation>,
    ) -> Result<(), String> {
        if self.busy() {
            return Err(
                "録音の保存が完了していません。完了を確認してから終了してください。".into(),
            );
        }
        if let Some(expected) = expected {
            expected.require_complete(&self.snapshot())?;
        }
        Ok(())
    }

    fn execute(
        &self,
        request: SaveRequest<'_>,
        storage: &Storage,
        events: &Events<'_>,
    ) -> Result<(), String> {
        let (session, origin) = request.target();
        events.publish(self, |s| {
            s.origin = origin.into();
            s.target_session_id = session.map(str::to_owned);
            s.phase = "scanning".into();
            s.error = None;
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let inventory = |mut items: Vec<Item>| {
                events.publish(self, |s| {
                    s.phase = "running".into();
                    for item in &mut items {
                        if let Some(prior) =
                            s.items.iter().find(|p| p.session_id == item.session_id)
                        {
                            item.started_at_ms = prior.started_at_ms.or(item.started_at_ms);
                            if origin == "stop" {
                                item.phase = "running".into();
                            }
                        }
                    }
                    if session.is_some() {
                        s.items.retain(|prior| {
                            !items.iter().any(|item| item.session_id == prior.session_id)
                        });
                        s.items.extend(items);
                    } else {
                        s.items = items;
                    }
                })
            };
            let progress = |mut item: Item| {
                if item.phase == "succeeded" {
                    match storage.recording_save_warning(&item.session_id) {
                        Ok(warning) => item.warning = warning,
                        Err(error) => (events.report_error)(&error),
                    }
                }
                events.publish(self, |s| {
                    if let Some(prior) =
                        s.items.iter_mut().find(|p| p.session_id == item.session_id)
                    {
                        item.started_at_ms = prior.started_at_ms.or(item.started_at_ms);
                        if item.phase == "running" {
                            item.progress = prior.progress.clone();
                        }
                        *prior = item;
                    }
                })
            };
            request.finish(storage, &inventory, &progress)
        }))
        .unwrap_or_else(|_| Err("録音の保存処理が停止しました。音声を保持しています".into()));
        let error = result.err().or_else(|| {
            let snapshot = self.snapshot();
            session
                .filter(|id| {
                    !snapshot.items.iter().any(|item| {
                        item.session_id == *id
                            && ["succeeded", "failed", "skipped"].contains(&item.phase.as_str())
                    })
                })
                .map(|_| "録音の保存対象を確認できません。元音声は保持しています".to_string())
        });
        if let Some(error) = &error {
            (events.report_error)(error);
        }
        events.publish(self, |s| {
            if let Some(error) = &error {
                for item in &mut s.items {
                    if matches!(item.phase.as_str(), "queued" | "running") {
                        item.phase = "failed".into();
                        item.error = Some(error.clone());
                    }
                }
            }
            s.phase = if error.is_some() {
                "failed"
            } else {
                "completed"
            }
            .into();
            s.error = error.clone();
        });
        error.map_or(Ok(()), Err)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RecordingSaveExpectation {
    pub run_id: String,
    pub revision: u64,
    pub session_ids: Vec<String>,
}
impl RecordingSaveExpectation {
    fn require_complete(&self, snapshot: &Snapshot) -> Result<(), String> {
        let mut expected = self.session_ids.clone();
        expected.sort();
        let mut actual: Vec<_> = snapshot
            .items
            .iter()
            .map(|i| i.session_id.clone())
            .collect();
        actual.sort();
        if expected.windows(2).any(|ids| ids[0] == ids[1])
            || self.run_id != snapshot.run_id
            || self.revision != snapshot.revision
            || expected != actual
            || snapshot.phase != "completed"
            || snapshot.error.is_some()
        {
            return Err(
                "録音の保存対象または状態が変更されました。保存完了を再確認してください。".into(),
            );
        }
        let scoped: Vec<_> = snapshot
            .items
            .iter()
            .filter(|item| {
                snapshot.origin == "startup"
                    || snapshot.target_session_id.as_deref() == Some(&item.session_id)
            })
            .collect();
        if snapshot.origin != "startup" && scoped.len() != 1
            || scoped
                .iter()
                .any(|item| !["succeeded", "skipped"].contains(&item.phase.as_str()))
        {
            return Err(
                "録音の保存完了を確認できません。アプリを表示したままにしています。".into(),
            );
        }
        Ok(())
    }
}
/// Desktop records history under the state lock and dispatches snapshots after it is released.
pub struct Events<'a> {
    pub history: &'a dyn Fn(&Snapshot, &Snapshot),
    pub emit: &'a dyn Fn(Snapshot),
    pub report_error: &'a dyn Fn(&str),
}

impl Events<'_> {
    fn publish(&self, recovery: &Recovery, change: impl FnOnce(&mut Snapshot)) {
        (self.emit)(recovery.update_with_history(change, self.history));
    }
}

pub fn observe_recorder_state(
    s: &mut Snapshot,
    session: &str,
    meeting: &str,
    title: &str,
    current: &RecordingSnapshot,
) {
    if s.items.iter().any(|i| {
        i.session_id == session && ["succeeded", "failed", "skipped"].contains(&i.phase.as_str())
    }) {
        return;
    }
    s.origin = "stop".into();
    s.target_session_id = Some(session.into());
    let failed = current.phase == RecordingPhase::Error;
    s.phase = if failed { "completed" } else { "running" }.into();
    s.error = None;
    let now = chrono::Utc::now().timestamp_millis();
    if let Some(item) = s.items.iter_mut().find(|i| i.session_id == session) {
        item.phase = if failed { "failed" } else { "running" }.into();
        item.error = current.error_message.clone();
        item.warning = None;
        if current.progress.is_some() {
            item.progress = current.progress.clone();
        }
    } else {
        s.items.push(Item {
            session_id: session.into(),
            meeting_id: meeting.into(),
            meeting_title: title.into(),
            phase: if failed { "failed" } else { "running" }.into(),
            started_at_ms: Some(now),
            error: current.error_message.clone(),
            warning: None,
            progress: current.progress.clone(),
            no_audio: false,
        });
    }
}
pub enum SaveRequest<'a> {
    Startup,
    Stop(&'a str),
    Retry(&'a str),
}

impl<'a> SaveRequest<'a> {
    pub fn target(&self) -> (Option<&'a str>, &'static str) {
        match self {
            Self::Startup => (None, "startup"),
            Self::Stop(session) => (Some(session), "stop"),
            Self::Retry(session) => (Some(session), "retry"),
        }
    }

    fn finish(
        self,
        storage: &Storage,
        inventory: &impl Fn(Vec<Item>),
        progress: &impl Fn(Item),
    ) -> Result<Vec<String>, String> {
        match self {
            Self::Stop(session) => {
                storage.save_closed_recording_observed(session, inventory, progress)
            }
            Self::Startup => storage.recover_recordings_observed_for(None, inventory, progress),
            Self::Retry(session) => {
                storage.recover_recordings_observed_for(Some(session), inventory, progress)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(session: &str, phase: &str) -> Item {
        Item {
            session_id: session.into(),
            meeting_id: format!("meeting-{session}"),
            meeting_title: "会議".into(),
            phase: phase.into(),
            started_at_ms: Some(100),
            error: None,
            warning: None,
            progress: None,
            no_audio: false,
        }
    }

    #[test]
    fn startup_progress_reports_only_the_active_startup_save() {
        let recovery = Recovery::default();
        assert!(recovery.startup_progress().is_none());
        recovery.update(|snapshot| {
            snapshot.phase = "running".into();
            snapshot.items = vec![item("finished", "succeeded"), item("active", "running")];
        });
        assert_eq!(recovery.startup_progress().unwrap().stage, "preparing");
        let progress = Progress {
            stage: "assembling_recording".into(),
            completed: 10,
            total: Some(20),
            unit: "frames",
        };
        recovery.update(|snapshot| snapshot.items[1].progress = Some(progress.clone()));
        assert_eq!(recovery.startup_progress(), Some(progress));
        recovery.update(|snapshot| snapshot.origin = "retry".into());
        assert!(recovery.startup_progress().is_none());
    }

    #[test]
    fn releasing_a_finished_reservation_notifies_with_the_completed_state() {
        let recovery = Recovery::default();
        let (send, receive) = std::sync::mpsc::channel();
        recovery.on_release(move |snapshot| {
            let _ = send.send((snapshot.phase, snapshot.revision));
        });
        // 何も終えていない予約の解放は、状態が変わらないので知らせない。
        drop(recovery.reserve().unwrap());
        assert!(receive.try_recv().is_err());
        let reservation = recovery.reserve().unwrap();
        recovery.update(|snapshot| snapshot.phase = "completed".into());
        assert_eq!(recovery.snapshot().phase, "running");
        drop(reservation);
        assert_eq!(receive.try_recv(), Ok(("completed".into(), 2)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn closed_recording_without_wav_proof_preserves_legacy_inputs_for_recovery() {
        use mon_storage::storage::recordings::{partial_test_fixture, PartialTestFixture};
        use mon_storage::storage::Storage;

        for reopen in [false, true] {
            let PartialTestFixture {
                temp,
                mut storage,
                session,
                base,
            } = partial_test_fixture();
            let evidence = || {
                std::fs::read_dir(&base)
                    .unwrap()
                    .map(|entry| {
                        let entry = entry.unwrap();
                        (entry.file_name(), std::fs::read(entry.path()).unwrap())
                    })
                    .collect::<std::collections::BTreeMap<_, _>>()
            };
            let before = evidence();
            let events = std::cell::RefCell::new(Vec::new());
            assert!(SaveRequest::Stop(&session.id)
                .finish(&storage, &|_| {}, &|item| {
                    events.borrow_mut().push(item)
                })
                .unwrap()
                .is_empty());
            let events = events.into_inner();
            let failed = events.last().unwrap();
            assert_eq!(failed.phase, "failed");
            assert!(!failed.no_audio);
            assert_eq!(
                failed.error.as_deref(),
                Some("録音WAVの確定範囲がないため、音声の取得を確認できませんでした。元音声は保持しています")
            );
            assert_eq!(evidence(), before);
            assert!(storage.canonical_audio_plan(&session.meeting_id).is_err());
            let diagnostics =
                serde_json::to_value(storage.meeting_list_diagnostics().unwrap()).unwrap();
            let recovery_targets: Vec<_> = diagnostics["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["reason"] == "audio_recovery")
                .map(|item| item["meetingId"].as_str().unwrap())
                .collect();
            assert_eq!(recovery_targets, [session.meeting_id.as_str()]);

            let request = if reopen {
                drop(storage);
                storage = Storage::open(temp.path().to_owned()).unwrap();
                SaveRequest::Startup
            } else {
                SaveRequest::Retry(&session.id)
            };
            assert_eq!(
                request.finish(&storage, &|_| {}, &|_| {}).unwrap(),
                [session.id]
            );
            assert!(storage
                .verify_canonical_audio(&session.meeting_id, &|| false)
                .is_ok());
        }
    }

    #[test]
    fn exit_waits_for_the_actual_worker_even_after_its_terminal_snapshot_is_published() {
        let recovery = Recovery::default();
        let reservation = recovery.reserve().unwrap();
        recovery.update(|snapshot| snapshot.phase = "completed".into());
        let pending = recovery.snapshot();
        assert_eq!(pending.phase, "running");
        assert!(recovery.require_exit_ready(None).is_err());
        drop(reservation);
        let complete = recovery.snapshot();
        assert_eq!(complete.phase, "completed");
        assert!(complete.revision > pending.revision);
        assert!(recovery.require_exit_ready(None).is_ok());
    }

    #[test]
    fn recovery_inventory_is_independent_and_versioned() {
        let recovery = Recovery::default();
        let idle = recovery.snapshot();
        assert!(!recovery.busy());
        let running = recovery.update(|s| s.phase = "scanning".into());
        assert!(recovery.busy());
        assert_eq!(idle.run_id, running.run_id);
        let done = recovery.update(|s| s.phase = "completed".into());
        assert!(!recovery.busy());
        assert!(done.revision > running.revision);
    }

    #[test]
    fn recovery_reservation_serializes_retries_and_releases_on_unwind() {
        let recovery = Recovery::default();
        let first = recovery.reserve().unwrap();
        assert!(recovery.busy());
        assert!(recovery.reserve().is_err());
        drop(first);
        let _ = std::panic::catch_unwind(|| {
            let _guard = recovery.reserve().unwrap();
            panic!("synthetic worker failure");
        });
        assert!(!recovery.busy());
        assert!(recovery.reserve().is_ok());
    }

    #[test]
    fn recording_save_exit_requires_the_same_inventory_revision_and_scoped_confirmed_result() {
        let make = |session: &str, phase: &str| Item {
            session_id: session.into(),
            meeting_id: session.into(),
            meeting_title: "会議".into(),
            phase: phase.into(),
            started_at_ms: Some(100),
            error: None,
            warning: None,
            progress: None,
            no_audio: false,
        };
        let mut snapshot = Snapshot {
            origin: "retry".into(),
            target_session_id: Some("current".into()),
            phase: "completed".into(),
            items: vec![make("old", "failed"), make("current", "succeeded")],
            ..Default::default()
        };
        let expected = RecordingSaveExpectation {
            run_id: snapshot.run_id.clone(),
            revision: snapshot.revision,
            session_ids: vec!["current".into(), "old".into()],
        };
        assert!(expected.require_complete(&snapshot).is_ok());
        snapshot.items[1].phase = "failed".into();
        assert!(expected.require_complete(&snapshot).is_err());
        snapshot.items[1].phase = "succeeded".into();
        snapshot.revision += 1;
        assert!(expected.require_complete(&snapshot).is_err());
        snapshot.revision = expected.revision;
        snapshot.items.push(make("new", "succeeded"));
        assert!(expected.require_complete(&snapshot).is_err());
        snapshot.items.pop();
        snapshot.origin = "startup".into();
        snapshot.target_session_id = None;
        assert!(expected.require_complete(&snapshot).is_err());
        snapshot.items[0].phase = "skipped".into();
        assert!(expected.require_complete(&snapshot).is_ok());
    }
}
