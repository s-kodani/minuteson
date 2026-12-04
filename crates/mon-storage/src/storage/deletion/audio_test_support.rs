use super::{intent, tests, Census};

use crate::storage::Storage;
use mon_core::operation::MaintenanceAdmission;
use std::path::PathBuf;
pub use tests::Fixture;

#[cfg(target_os = "macos")]
pub use super::disposition::Disposition;

#[cfg(target_os = "macos")]
pub struct PreviewEntry {
    pub relative_path: String,
    pub disposition: Disposition,
}

#[cfg(target_os = "macos")]
pub struct Preview {
    pub audio_files: usize,
    pub entries: Vec<PreviewEntry>,
}

#[cfg(target_os = "macos")]
pub fn preview(storage: &Storage, meeting: &str) -> Preview {
    let view = Census::capture(storage, meeting, &|| false)
        .unwrap()
        .preview(&uuid::Uuid::new_v4().to_string())
        .unwrap();
    Preview {
        audio_files: view.audio_files,
        entries: view
            .entries
            .into_iter()
            .map(|entry| PreviewEntry {
                relative_path: entry.relative_path,
                disposition: entry.disposition,
            })
            .collect(),
    }
}

pub fn fixture() -> (tempfile::TempDir, Storage, String, PathBuf) {
    let fixture = tests::Fixture::new();
    (fixture.base, fixture.storage, fixture.meeting, fixture.path)
}

pub fn prepare(storage: &Storage, meeting: &str, admission: &dyn MaintenanceAdmission) -> String {
    let never = &crate::storage::test_support::never_cancelled;
    let operation = uuid::Uuid::new_v4().to_string();
    intent::prepare(
        storage,
        &operation,
        &Census::capture(storage, meeting, never).unwrap(),
        intent::Policy {
            include_unregistered_audio: true,
            retain_unclassified: true,
        },
        admission,
        never,
    )
    .unwrap();
    operation
}

pub fn start(
    storage: &Storage,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    intent::removal::start(storage, operation, admission, check).map(|_| ())
}

pub fn run(
    storage: &Storage,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    intent::removal::run(storage, operation, admission, check).map(|_| ())
}

pub fn finish(
    storage: &Storage,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    intent::removal::completion::finish(storage, operation, admission, check).map(|_| ())
}

pub fn phase(storage: &Storage, operation: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT state FROM maintenance_operations WHERE id=?1",
            [operation],
            |row| row.get(0),
        )
        .unwrap()
}
