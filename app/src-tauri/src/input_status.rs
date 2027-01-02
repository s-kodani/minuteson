//! Binding telemetry is neither PCM arrival nor persistence. Pin its directory
//! before spawning the helper, and age repeated publications conservatively.
pub(crate) mod diagnostics;

#[cfg(all(test, windows))]
pub(crate) use mon_recording::input_status::journal;
pub(crate) use mon_recording::input_status::{persistence, Snapshot, StatusReader};
