//! The lock of the admission state. Releasing it reports a change that screens
//! can see, so they do not have to ask on a timer.
use super::{Kind, Request, Scope, State};
use std::ops::{Deref, DerefMut};
use std::panic::AssertUnwindSafe;
use std::sync::{Condvar, LockResult, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Gate {
    state: Mutex<State>,
    /// The listener holds no state of the gate, so it is safe across unwinding.
    notify: AssertUnwindSafe<OnceLock<Box<dyn Fn() + Send + Sync>>>,
}

/// 画面の受付可否に表れる状態。
#[derive(PartialEq)]
struct Visible {
    blocker: Option<Kind>,
    cleanup_retired: Option<bool>,
    meeting_deletions: usize,
    restart_required: bool,
}

impl State {
    fn visible(&self) -> Visible {
        let mut request = Request::new(Kind::GlobalMaintenance, Scope::Global);
        request.drain_notices = true;
        Visible {
            blocker: self.admission(request, false).blocker(),
            cleanup_retired: self.model_cleanup.active.as_ref().map(|job| job.retired),
            meeting_deletions: self.meeting_deletions.len(),
            restart_required: self.storage_restart_required,
        }
    }
}

impl Gate {
    pub(super) fn on_change(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.notify.set(Box::new(notify));
    }

    /// For changes kept outside the state. Call without holding the lock.
    pub(super) fn changed(&self) {
        if let Some(notify) = self.notify.get() {
            notify();
        }
    }

    pub(super) fn lock(&self) -> LockResult<Locked<'_>> {
        match self.state.lock() {
            Ok(guard) => Ok(Locked::new(self, guard)),
            Err(poisoned) => Err(PoisonError::new(Locked::new(self, poisoned.into_inner()))),
        }
    }

    #[cfg(test)]
    pub(super) fn try_lock(&self) -> std::sync::TryLockResult<MutexGuard<'_, State>> {
        self.state.try_lock()
    }
}

pub(super) struct Locked<'a> {
    gate: &'a Gate,
    /// `None` only while the guard is handed to a condition variable.
    guard: Option<MutexGuard<'a, State>>,
    before: Visible,
}

impl<'a> Locked<'a> {
    fn new(gate: &'a Gate, guard: MutexGuard<'a, State>) -> Self {
        Self {
            gate,
            before: guard.visible(),
            guard: Some(guard),
        }
    }

    pub(super) fn wait_timeout(mut self, idle: &Condvar, timeout: Duration) -> LockResult<Self> {
        let guard = self.guard.take().expect("the gate is held");
        match idle.wait_timeout(guard, timeout) {
            Ok((guard, _)) => {
                self.guard = Some(guard);
                Ok(self)
            }
            Err(poisoned) => {
                self.guard = Some(poisoned.into_inner().0);
                Err(PoisonError::new(self))
            }
        }
    }
}

impl Deref for Locked<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.guard.as_ref().expect("the gate is held")
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.guard.as_mut().expect("the gate is held")
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        let Some(guard) = self.guard.take() else {
            return;
        };
        let changed = guard.visible() != self.before;
        drop(guard);
        if changed {
            self.gate.changed();
        }
    }
}
