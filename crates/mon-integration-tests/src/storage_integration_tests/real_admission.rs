//! Registers the real admission gate before storage tests run. On macOS the
//! startup crate also provides the owned copy inspection they need.
#[cfg(not(target_os = "macos"))]
pub use mon_admission::test_support::install;
#[cfg(target_os = "macos")]
pub use mon_startup::bootstrap::native_fixture::install;
