//! Transient, worker-local measurements. Never a storage or deletion permit.
use crate::job::JobSnapshot;
use serde::Serialize;
use std::{
    cell::RefCell,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// Diagnostic details keep the caller's context unless it supplies a meeting.
pub enum DetailContext<'a> {
    Current(&'a str),
    Meeting {
        category: &'a str,
        meeting_id: &'a str,
    },
}

pub enum Event<'a> {
    Job(&'a JobSnapshot),
    Error {
        category: &'a str,
        message: &'a str,
    },
    Detail {
        context: DetailContext<'a>,
        stage: &'a str,
        level: &'a str,
        elapsed: Duration,
        message: &'a str,
    },
    Measured {
        category: &'a str,
        elapsed: Duration,
        read_bytes: u64,
        full_file_checks: u64,
        db_wait_ns: u128,
        db_hold_ns: u128,
    },
}

static OUTPUT: OnceLock<fn(Event<'_>)> = OnceLock::new();

/// Installs the application's process-wide diagnostics adapter.
pub fn install_output(output: fn(Event<'_>)) {
    OUTPUT.get_or_init(|| output);
}

fn emit(event: Event<'_>) {
    if let Some(output) = OUTPUT.get() {
        output(event);
    }
}

pub fn job(job: &JobSnapshot) {
    emit(Event::Job(job));
}

pub fn report_error(category: &str, message: &str) {
    emit(Event::Error { category, message });
}

pub fn detail(
    context: DetailContext<'_>,
    stage: &str,
    level: &str,
    elapsed: Duration,
    message: &str,
) {
    emit(Event::Detail {
        context,
        stage,
        level,
        elapsed,
        message,
    });
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub stage: String,
    pub completed: u64,
    pub total: Option<u64>,
    pub unit: &'static str,
}
struct Observation {
    category: &'static str,
    started: Instant,
    notified: Instant,
    notified_completed: u64,
    progress: Progress,
    bytes: u64,
    scans: u64,
    phase_started: Instant,
    db_wait_ns: u128,
    db_hold_ns: u128,
    callback: Box<dyn Fn(Progress)>,
}
thread_local! { static CURRENT: RefCell<Option<Observation>> = const { RefCell::new(None) }; }
pub struct Scope(Option<Observation>);
impl Scope {
    pub fn enter(category: &'static str, callback: impl Fn(Progress) + 'static) -> Self {
        let prior = CURRENT.with(|c| {
            c.replace(Some(Observation {
                category,
                started: Instant::now(),
                notified: Instant::now(),
                notified_completed: 0,
                progress: Progress {
                    stage: "preparing".into(),
                    completed: 0,
                    total: None,
                    unit: "bytes",
                },
                bytes: 0,
                scans: 0,
                phase_started: Instant::now(),
                db_wait_ns: 0,
                db_hold_ns: 0,
                callback: Box::new(callback),
            }))
        });
        Self(prior)
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        let old = CURRENT.with(|c| c.replace(self.0.take()));
        if let Some(o) = old {
            (o.callback)(o.progress);
            emit(Event::Measured {
                category: o.category,
                elapsed: o.started.elapsed(),
                read_bytes: o.bytes,
                full_file_checks: o.scans,
                db_wait_ns: o.db_wait_ns,
                db_hold_ns: o.db_hold_ns,
            });
        }
    }
}
pub fn stage(name: &str, total: Option<u64>, unit: &'static str) {
    CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            detail(
                DetailContext::Current(o.category),
                &o.progress.stage,
                "info",
                o.phase_started.elapsed(),
                "工程完了",
            );
            o.progress = Progress {
                stage: name.into(),
                completed: 0,
                total,
                unit,
            };
            o.phase_started = Instant::now();
            o.notified = Instant::now();
            o.notified_completed = 0;
            (o.callback)(o.progress.clone());
        }
    });
}
/// Observe a shared storage boundary only for the worker that requested it.
pub fn stage_for(category: &str, name: &str, total: Option<u64>, unit: &'static str) {
    let active = CURRENT.with(|c| c.borrow().as_ref().is_some_and(|o| o.category == category));
    if active {
        stage(name, total, unit);
    }
}
/// Report an absolute worker count without restarting an unchanged stage.
pub fn report(name: &str, completed: u64, total: u64, unit: &'static str) {
    let changed = CURRENT.with(|c| {
        c.borrow().as_ref().is_some_and(|o| {
            o.progress.stage != name || o.progress.total != Some(total) || o.progress.unit != unit
        })
    });
    if changed {
        stage(name, Some(total), unit);
    }
    CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            o.progress.completed = completed;
            // A throttled byte advance can already have reached the final count.
            if o.notified_completed != completed
                && (completed == total || o.notified.elapsed().as_millis() >= 250)
            {
                o.notified = Instant::now();
                o.notified_completed = completed;
                (o.callback)(o.progress.clone());
            }
        }
    });
}
pub struct LockGuard<'a, T> {
    guard: std::sync::MutexGuard<'a, T>,
    started: Instant,
}
pub fn lock<T>(connection: &std::sync::Mutex<T>) -> Result<LockGuard<'_, T>, String> {
    let started = Instant::now();
    let guard = connection.lock().map_err(|_| "DBロックを取得できません")?;
    CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            o.db_wait_ns += started.elapsed().as_nanos();
        }
    });
    Ok(LockGuard {
        guard,
        started: Instant::now(),
    })
}
impl<T> std::ops::Deref for LockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}
impl<T> std::ops::DerefMut for LockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}
impl<T> Drop for LockGuard<'_, T> {
    fn drop(&mut self) {
        CURRENT.with(|c| {
            if let Some(o) = c.borrow_mut().as_mut() {
                o.db_hold_ns += self.started.elapsed().as_nanos();
            }
        });
    }
}
pub fn advance(count: u64) {
    CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            o.progress.completed = o.progress.completed.saturating_add(count);
            if o.notified.elapsed().as_millis() >= 250 {
                o.notified = Instant::now();
                o.notified_completed = o.progress.completed;
                (o.callback)(o.progress.clone());
            }
        }
    });
}
pub fn advance_for(category: &str, count: u64) {
    let active = CURRENT.with(|c| c.borrow().as_ref().is_some_and(|o| o.category == category));
    if active {
        advance(count);
    }
}

pub fn read(count: usize) {
    let bytes = CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            o.bytes = o.bytes.saturating_add(count as u64);
            o.progress.unit == "bytes"
        } else {
            false
        }
    });
    if bytes {
        advance(count as u64);
    }
}
pub fn file_check() {
    CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            o.scans += 1;
        }
    });
}
pub fn measurements() -> (u64, u64) {
    CURRENT.with(|c| c.borrow().as_ref().map_or((0, 0), |o| (o.bytes, o.scans)))
}

// Join child measurements without treating inspection bytes as saved capacity.
pub fn absorb(bytes: u64, scans: u64) {
    CURRENT.with(|c| {
        if let Some(o) = c.borrow_mut().as_mut() {
            o.bytes = o.bytes.saturating_add(bytes);
            o.scans = o.scans.saturating_add(scans);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use std::time::Duration;

    #[test]
    fn category_scoped_boundaries_do_not_change_other_workers() {
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let captured = notifications.clone();
        let _scope = Scope::enter("recording_save", move |p| captured.borrow_mut().push(p));
        report("mixing_audio", 10, 10, "frames");
        let before = notifications.borrow().clone();
        stage_for("import", "import_verifying_audio", None, "bytes");
        assert_eq!(*notifications.borrow(), before);
        CURRENT.with(|c| assert_eq!(c.borrow().as_ref().unwrap().progress.stage, "mixing_audio"));
    }

    #[test]
    fn absolute_progress_preserves_counts_and_throttles_until_final_frame() {
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let captured = notifications.clone();
        let _scope = Scope::enter("recording_save", move |p| captured.borrow_mut().push(p));
        report("mixing_audio", 0, 30, "frames");
        report("mixing_audio", 10, 30, "frames");
        assert_eq!(notifications.borrow().len(), 1);
        CURRENT.with(|c| {
            let mut current = c.borrow_mut();
            let o = current.as_mut().unwrap();
            assert_eq!(o.progress.completed, 10);
            o.notified = Instant::now() - Duration::from_millis(250);
        });
        report("mixing_audio", 20, 30, "frames");
        // Deterministically keep the final update inside the throttle window.
        CURRENT.with(|c| c.borrow_mut().as_mut().unwrap().notified = Instant::now());
        report("mixing_audio", 30, 30, "frames");
        let counts: Vec<_> = notifications.borrow().iter().map(|p| p.completed).collect();
        assert_eq!(counts, vec![0, 20, 30]);
        assert!(notifications.borrow().iter().all(|p| p.total == Some(30)));
    }

    #[test]
    fn absolute_progress_initializes_a_new_stage_once() {
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let captured = notifications.clone();
        let _scope = Scope::enter("recording_save", move |p| captured.borrow_mut().push(p));
        stage("checking_audio", None, "bytes");
        report("mixing_audio", 0, 10, "frames");
        report("mixing_audio", 10, 10, "frames");
        report("mixing_audio", 10, 10, "frames");
        assert_eq!(notifications.borrow().len(), 3);
        assert_eq!(notifications.borrow()[2].completed, 10);
        // A different total identifies a new measured stage.
        report("mixing_audio", 0, 20, "frames");
        assert_eq!(notifications.borrow()[3].completed, 0);
        assert_eq!(notifications.borrow()[3].total, Some(20));
    }

    #[test]
    fn final_report_publishes_a_throttled_copy_count_before_verification() {
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let captured = notifications.clone();
        let _scope = Scope::enter("data", move |p| captured.borrow_mut().push(p));
        stage("relocation_copy", Some(10), "bytes");
        CURRENT.with(|c| c.borrow_mut().as_mut().unwrap().notified = Instant::now());
        advance_for("data", 10);
        report("relocation_copy", 10, 10, "bytes");
        report("relocation_copy", 10, 10, "bytes");
        stage("relocation_verify_target", None, "bytes");

        let notifications = notifications.borrow();
        assert_eq!(notifications.len(), 3);
        assert_eq!(notifications[1].stage, "relocation_copy");
        assert_eq!(notifications[1].completed, 10);
        assert_eq!(notifications[1].total, Some(10));
        assert_eq!(notifications[2].stage, "relocation_verify_target");
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisPreparationProgress {
    pub meeting_title: String,
    pub meeting_id: String,
    pub operation_id: String,
    pub phase: String,
    pub completed: Option<u64>,
    pub total: Option<u64>,
    pub started_at_ms: i64,
    pub sequence: u64,
}
