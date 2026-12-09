//! Binding telemetry is neither PCM arrival nor persistence. Pin its directory
//! before spawning the helper, and age repeated publications conservatively.
pub(crate) mod commands;
pub(crate) mod diagnostics;

#[cfg(test)]
pub(crate) use mon_recording::input_status::archived::{
    Acknowledge, ArchivedInputs, Target, PAUSED,
};
#[cfg(all(test, windows))]
pub(crate) use mon_recording::input_status::journal;
pub(crate) use mon_recording::input_status::{
    archived, notice_window_visible, persistence, queue, Receipt, Snapshot, StatusReader,
};

#[cfg(all(test, any(unix, windows)))]
#[path = "input_status/archived/tests.rs"]
mod archived_unix_tests;

#[cfg(all(test, windows))]
#[path = "input_status/archived/windows_tests.rs"]
mod archived_windows_tests;
