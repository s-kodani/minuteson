//! Finish only previously fixed deletion scopes; never create consent or adopt
//! changed files. Unstarted operations are cancelled without removing data.
use crate::storage::Storage;
use mon_core::operation::MaintenanceAdmission;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Keep,
    Finish,
    Preserve,
}

fn action(pending: bool, phase: &str, executable: bool, keep: bool) -> Action {
    if !pending {
        return Action::Preserve;
    }
    if phase == "not_started" && keep {
        return Action::Keep;
    }
    if executable
        && matches!(
            phase,
            "files" | "database_files" | "database" | "availability" | "awaiting_ack"
        )
    {
        Action::Finish
    } else {
        Action::Preserve
    }
}

pub fn meeting(
    storage: &Storage,
    lease: &dyn MaintenanceAdmission,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<bool, String> {
    lease.validate_active()?;
    let mut prepared =
        super::operations::Prepared::pending(storage, operation, &|| lease.cancelled() || check())?;
    let p = prepared.preview();
    let next = if p.scope_mode == "directory" && p.pending && p.execute_allowed {
        Action::Finish
    } else {
        action(p.pending, &p.phase, p.execute_allowed, p.keep_allowed)
    };
    match next {
        Action::Keep => {
            prepared.keep(storage, lease, &p.confirmation_id, check)?;
        }
        Action::Finish => {
            prepared.execute(storage, lease, &p.confirmation_id, false, check, &|_| {})?;
        }
        Action::Preserve => return Ok(false),
    }
    Ok(true)
}

pub fn audio(
    storage: &Storage,
    lease: &dyn MaintenanceAdmission,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<bool, String> {
    let mut prepared =
        super::audio::operations::Prepared::pending(storage, operation, lease, check)?;
    let p = prepared.preview();
    match action(p.pending, &p.phase, p.execute_allowed, p.keep_allowed) {
        Action::Keep => {
            prepared.keep(storage, lease, &p.confirmation_id, check)?;
        }
        Action::Finish => {
            prepared.execute(storage, lease, &p.confirmation_id, false, check, &|_| {})?;
        }
        Action::Preserve => return Ok(false),
    }
    Ok(true)
}

pub fn model(
    storage: &Storage,
    root: &Path,
    lease: &dyn MaintenanceAdmission,
    operation: &str,
    check: &impl Fn() -> bool,
) -> Result<bool, String> {
    let mut prepared =
        super::models::operations::Prepared::pending(storage, root, operation, lease, check)?;
    let p = prepared.preview();
    let next = if p.scope_mode == "directory" && p.pending && p.execute_allowed {
        Action::Finish
    } else {
        action(p.pending, &p.phase, p.execute_allowed, p.keep_allowed)
    };
    match next {
        Action::Keep => {
            prepared.keep(storage, lease, &p.confirmation_id, check)?;
        }
        Action::Finish => {
            prepared.execute(storage, lease, &p.confirmation_id, false, check, &|_| {})?;
        }
        Action::Preserve => return Ok(false),
    }
    Ok(true)
}

#[cfg(all(test, any(unix, windows)))]
#[path = "../../storage_integration_tests/retained/deletion/automatic_tests.rs"]
mod tests;

#[cfg(all(test, any(unix, windows)))]
#[path = "../../storage_integration_tests/retained/deletion/earlier_record_tests.rs"]
mod earlier_record_tests;
