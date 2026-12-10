//! Explicit local smoke trials. Not publisher authentication, quality scoring,
//! profile application, or permission to silently run a package on startup.
use crate::storage::Storage;
#[cfg(test)]
use mon_models::compatibility::artifact_names;
#[cfg(test)]
use mon_models::compatibility::settings;
use mon_models::compatibility::{package_settings, CheckState, CheckSummary, ProbeReport};
use mon_models::package::{Engine, Role};
use mon_models::placement::{canonical_id, PlacementRecord};
use std::path::Path;

mod probe;

pub fn check(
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
            // The longest limit of any engine; each engine is held to its own.
            probe::limit(Engine::Llama),
            cancelled,
        )
    }
}

/// Read-only evidence verification. Unlike `check`, a missing operation can
/// never fall through to starting an executable or creating trial intent.
pub fn verify_success(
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
#[cfg(test)]
mod tests;
