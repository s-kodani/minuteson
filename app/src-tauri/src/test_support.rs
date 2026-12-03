//! Shared inputs for native unit tests.
//! Storage-owned helpers are re-exported so existing Desktop tests keep their paths.
//! The definitions live in `storage::test_support` and are compiled only for tests.

#[cfg(target_os = "macos")]
pub(crate) use crate::storage::test_support::relocation_identity;
#[cfg(unix)]
pub(crate) use crate::storage::test_support::worker_script;
pub(crate) use crate::storage::test_support::{absolute, never_cancelled};

/// One second of canonical audio for protocol-only CLI tests.
pub(crate) fn write_wave(path: &std::path::Path) {
    let mut bytes = crate::audio::wave::header(16_000).unwrap();
    bytes.resize(bytes.len() + 32_000, 0);
    std::fs::write(path, bytes).unwrap();
}
