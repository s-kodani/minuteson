//! Retirement of duplicate models takes the model deletion lane. Its visible
//! state changes under the same lock as the owner; the application runs it.
use super::{data_maintenance::DataMaintenanceLease, model_preparation::ModelPreparationLease, *};
use std::sync::Arc;

pub use mon_storage::storage::deletion::models::cleanup::Job;

/// The running cleanup, and a revision that moves on every start and release.
#[derive(Clone, Default)]
pub struct Cleanup {
    pub revision: u64,
    pub active: Option<Job>,
}

/// What a running cleanup is called on the screens: the cleanup of the models
/// of an engine that has ended (Whisper) is named apart from the cleanup of
/// duplicates. Every refusal below starts with this name.
pub fn cleanup_activity(retired: bool) -> &'static str {
    if retired {
        "使わなくなったモデルを整理中"
    } else {
        "重複モデルを整理中"
    }
}

/// The refusal of an audio import while a cleanup runs.
pub fn cleanup_blocks_import(retired: bool) -> String {
    format!(
        "{}です。完了後に音声取り込みを開始できます。",
        cleanup_activity(retired)
    )
}

/// The refusal of a capture test while a cleanup runs.
pub fn cleanup_blocks_capture_test(retired: bool) -> String {
    format!(
        "{}です。完了後に録音前テストを開始できます。",
        cleanup_activity(retired)
    )
}

impl Admission {
    /// Whether the running cleanup is of the models of an ended engine, or
    /// `None` when none runs. Read it in one call with the decision to refuse.
    pub fn model_cleanup_retired(&self) -> Option<bool> {
        self.model_cleanup_state()
            .ok()?
            .active
            .map(|job| job.retired)
    }

    pub fn model_cleanup_state(&self) -> Result<Cleanup, String> {
        self.state
            .lock()
            .map(|state| state.model_cleanup.clone())
            .map_err(|_| "モデル整理の状態を確認できません".into())
    }

    pub fn model_cleanup_active(&self) -> bool {
        self.model_cleanup_state()
            .is_ok_and(|state| state.active.is_some())
    }

    /// Automatic cleanup may start: not exiting, not disabled by a failure and
    /// not suspended by an unfinished model preparation.
    pub fn model_cleanup_allowed(&self) -> bool {
        !self.shutdown.load(Ordering::Acquire)
            && !self.model_cleanup_disabled.load(Ordering::Acquire)
            && !self.model_cleanup_suspended.load(Ordering::Acquire)
    }

    pub fn disable_model_cleanup(&self) {
        self.model_cleanup_disabled.store(true, Ordering::Release);
    }

    pub fn model_application_finished(&self) {
        self.model_cleanup_suspended.store(false, Ordering::Release);
    }

    /// Reserves the lane for one cleanup, or hands the lane of a finishing
    /// `preparation` over to it. `None` keeps every current owner.
    pub fn begin_model_cleanup(
        &self,
        job: Job,
        recording_active: bool,
        import_blocked: bool,
        preparation: Option<&ModelPreparationLease<'_>>,
    ) -> Result<Option<DataMaintenanceLease>, String> {
        let preparation = preparation.map(|lease| &lease.cancel);
        let mut state = self
            .state
            .lock()
            .map_err(|_| "モデル整理の状態を取得できません")?;
        if recording_active
            || import_blocked
            || preparation.is_none() && self.model_cleanup_suspended.load(Ordering::Acquire)
        {
            return Ok(None);
        }
        let preparation = match preparation {
            Some(owner) => {
                if owner.load(Ordering::Acquire)
                    || !state
                        .model_preparation
                        .as_ref()
                        .is_some_and(|active| operation::same_owner(active, owner))
                {
                    return Ok(None);
                }
                state.model_preparation.take()
            }
            None => None,
        };
        let request = Request::new(Kind::ModelDeletion, Scope::ModelCatalog);
        if !state
            .admission(request, self.shutdown.load(Ordering::SeqCst))
            .can_reserve()
        {
            if preparation.is_some() {
                state.model_preparation = preparation;
            }
            return Ok(None);
        }
        let lease = self.reserve_model_deletion(
            &mut state,
            preparation.unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
        );
        state.model_cleanup.revision += 1;
        state.model_cleanup.active = Some(job);
        Ok(Some(lease))
    }
}
