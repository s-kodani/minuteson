//! Claims the idle controller for startup cleanup without replacing a
//! foreground operation. The application then runs the cleanup under the same
//! exclusive admission as foreground deletion and finishes the operation.
use super::*;

pub fn reserve(state: &DataController) -> Result<Option<(Snapshot, Arc<AtomicBool>)>, String> {
    let mut guard = state
        .state
        .lock()
        .map_err(|_| "データ操作の状態を確認できません")?;
    if guard.closing
        || guard.selection.is_some()
        || guard.snapshot.control_phase() != Some(Phase::Idle)
        || guard.snapshot.token.is_some()
    {
        return Ok(None);
    }
    guard.snapshot = Snapshot {
        revision: guard.snapshot.revision + 1,
        token: Some(Uuid::new_v4().to_string()),
        kind: Some(Kind::Deletion),
        phase: Phase::Verifying.into(),
        busy: true,
        ..Snapshot::default()
    };
    guard.cancel = Arc::new(AtomicBool::new(false));
    Ok(Some((guard.snapshot.clone(), guard.cancel.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_reservation_is_nonblocking_and_does_not_replace_foreground_work() {
        let controller = DataController::default();
        let (snapshot, cancel) = reserve(&controller).unwrap().unwrap();
        assert!(controller.state.try_lock().is_ok());
        assert!(controller.snapshot().unwrap().busy);
        assert!(controller.begin(Kind::Backup).is_err());
        assert!(reserve(&controller).unwrap().is_none());
        cancel.store(true, Ordering::Release);
        controller
            .finish(snapshot.token.as_deref().unwrap(), Completion::default())
            .unwrap();
        assert!(!controller.snapshot().unwrap().busy);
        assert_eq!(controller.snapshot().unwrap().phase, "cancelled");
        let foreground = DataController::default();
        let (old, _, _) = foreground.begin(Kind::Backup).unwrap();
        assert!(reserve(&foreground).unwrap().is_none());
        assert_eq!(foreground.snapshot().unwrap().token, old.token);
        let closing = DataController::default();
        closing.state.lock().unwrap().closing = true;
        assert!(reserve(&closing).unwrap().is_none());
    }
}
