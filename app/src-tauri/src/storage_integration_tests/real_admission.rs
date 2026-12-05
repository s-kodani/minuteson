//! Registers the real admission gate before storage tests run. The registration
//! is shared with the startup tests, whose crate also owns the copy inspection.
#[cfg(not(target_os = "macos"))]
pub use mon_admission::test_support::install;
#[cfg(target_os = "macos")]
pub use mon_startup::bootstrap::native_fixture::install;
