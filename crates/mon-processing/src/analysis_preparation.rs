//! Transient observations. Durable flow/job reads remain authoritative.
pub use mon_core::observation::AnalysisPreparationProgress as Progress;
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

fn entries() -> &'static Mutex<BTreeMap<String, Progress>> {
    static STATE: OnceLock<Mutex<BTreeMap<String, Progress>>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}
type Notify = Box<dyn Fn(&str) + Send + Sync>;
static NOTIFY: OnceLock<Notify> = OnceLock::new();
/// 準備の開始・進み・終了を会議の ID で知らせる先を、起動時に1回だけ登録する。
/// 一覧のロックを解放してから呼ぶ。通知先は処理を止めないこと。
pub fn on_change(notify: impl Fn(&str) + Send + Sync + 'static) {
    let _ = NOTIFY.set(Box::new(notify));
}
fn changed(meeting: &str) {
    if let Some(notify) = NOTIFY.get() {
        notify(meeting);
    }
}
pub struct Scope {
    meeting: String,
    operation: String,
    owns: bool,
}
pub fn begin(meeting: &str, operation: &str) -> Scope {
    let mut owns = false;
    if let Ok(mut entries) = entries().lock() {
        if !entries
            .get(meeting)
            .is_some_and(|p| p.operation_id == operation)
        {
            entries.insert(
                meeting.into(),
                Progress {
                    meeting_title: String::new(),
                    meeting_id: meeting.into(),
                    operation_id: operation.into(),
                    phase: "waiting".into(),
                    completed: None,
                    total: None,
                    started_at_ms: chrono::Utc::now().timestamp_millis(),
                    sequence: 0,
                },
            );
            owns = true;
        }
    }
    if owns {
        changed(meeting);
    }
    Scope {
        meeting: meeting.into(),
        operation: operation.into(),
        owns,
    }
}

pub fn update(
    meeting: &str,
    operation: &str,
    phase: &str,
    completed: Option<u64>,
    total: Option<u64>,
) {
    let applied = entries().lock().is_ok_and(|mut entries| {
        let Some(p) = entries
            .get_mut(meeting)
            .filter(|p| p.operation_id == operation)
        else {
            return false;
        };
        p.phase = phase.into();
        p.completed = completed;
        p.total = total;
        p.sequence += 1;
        true
    });
    if applied {
        changed(meeting);
    }
}
pub fn snapshot() -> Vec<Progress> {
    entries()
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default()
}
impl Drop for Scope {
    fn drop(&mut self) {
        let removed = entries().lock().is_ok_and(|mut entries| {
            let held = self.owns
                && entries
                    .get(&self.meeting)
                    .is_some_and(|p| p.operation_id == self.operation);
            held && entries.remove(&self.meeting).is_some()
        });
        if removed {
            changed(&self.meeting);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn start_update_and_end_notify_after_the_registry_is_released() {
        let (send, receive) = mpsc::channel();
        on_change(move |meeting| {
            if meeting == "notify-meeting" {
                // 通知の中から読み取れる（ロックを持ったまま呼ぶと戻らない）。
                let row = snapshot().into_iter().find(|p| p.meeting_id == meeting);
                let _ = send.send(row.map(|p| (p.phase, p.sequence)));
            }
        });
        let next = || receive.recv_timeout(Duration::from_secs(5));
        let worker = std::thread::spawn(|| {
            let scope = begin("notify-meeting", "operation");
            // 同じ受付の重複、別の受付の更新は状態を変えない。
            drop(begin("notify-meeting", "operation"));
            update("notify-meeting", "other", "mix", None, None);
            update("notify-meeting", "operation", "mix", Some(1), Some(2));
            drop(scope);
        });
        assert_eq!(next(), Ok(Some(("waiting".into(), 0))));
        assert_eq!(next(), Ok(Some(("mix".into(), 1))));
        assert_eq!(next(), Ok(None));
        worker.join().unwrap();
        assert!(receive.try_recv().is_err(), "変化のない呼び出しが通知した");
    }
}
