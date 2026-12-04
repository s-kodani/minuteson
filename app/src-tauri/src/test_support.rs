//! Shared inputs for native unit tests.
//! Storage-owned helpers are re-exported so existing Desktop tests keep their paths.
//! The definitions live in `storage::test_support` and are compiled only for tests.

#[cfg(target_os = "macos")]
pub(crate) use crate::storage::test_support::relocation_identity;
#[cfg(unix)]
pub(crate) use crate::storage::test_support::worker_script;
pub(crate) use crate::storage::test_support::{absolute, never_cancelled};

pub(crate) use mon_processing::test_support::write_wave;
