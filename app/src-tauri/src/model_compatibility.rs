//! Explicit local smoke trials. Not publisher authentication, quality scoring,
//! profile application, or permission to silently run a package on startup.
use crate::model_inspection::{Engine, Role};
use crate::model_placement::PlacementRecord;
use crate::storage::Storage;
use std::path::Path;

pub(crate) mod commands;
mod probe;

#[cfg(test)]
pub(crate) use mon_models::compatibility::{artifact_names, Artifact};
pub(crate) use mon_models::compatibility::{settings, CheckState, CheckSummary, ProbeReport};
pub(crate) use mon_models::placement::canonical_id;

pub(crate) fn check(
    storage: &Storage,
    models_root: &Path,
    operation: &str,
    package: &str,
    expected_review: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<CheckSummary, String> {
    {
        probe::check(
            storage,
            models_root,
            operation,
            package,
            expected_review,
            std::time::Duration::from_secs(120),
            cancelled,
        )
    }
}

/// Read-only evidence verification. Unlike `check`, a missing operation can
/// never fall through to starting an executable or creating trial intent.
pub(crate) fn verify_success(
    storage: &Storage,
    models_root: &Path,
    operation: &str,
    package: &str,
    expected_review: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<(PlacementRecord, std::path::PathBuf), String> {
    {
        storage.verify_model_check_success(
            models_root,
            operation,
            package,
            expected_review,
            cancelled,
        )
    }
}

#[cfg(test)]
mod native_tests;
#[cfg(all(test, unix))]
mod tests;
