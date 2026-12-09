#[cfg(any(target_os = "macos", windows))]
pub mod bootstrap;
pub mod startup_attention;

#[cfg(all(any(target_os = "macos", windows), any(test, feature = "test-support")))]
mod movement_view;
#[cfg(all(any(target_os = "macos", windows), any(test, feature = "test-support")))]
pub use movement_view::{MovePreview, MoveReceipt};

#[cfg(any(target_os = "macos", windows))]
use mon_core::observation as operation_observation;
#[cfg(any(target_os = "macos", windows))]
use mon_native::fs as native_fs;
#[cfg(windows)]
use mon_native::windows_files;
#[cfg(any(target_os = "macos", windows))]
use mon_storage::storage;
#[cfg(all(any(target_os = "macos", windows), any(test, feature = "test-support")))]
use mon_storage::test_support;
