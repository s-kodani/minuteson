//! Backup, restore and deletion operations of the settings screen: the
//! server-owned selection and confirmation, the work with its cancellation and
//! completion, and the housekeeping that yields to them. The application owns
//! windows, dialogs, threads, events, history, logs and the observations that
//! admission needs.

pub(crate) use mon_core::observation as operation_observation;
pub(crate) use mon_storage::storage;
#[cfg(any(test, all(any(unix, windows), feature = "test-support")))]
pub(crate) use mon_storage::test_support;

pub mod data_controller;
#[cfg(any(unix, windows))]
pub mod wav_receipt_maintenance;
