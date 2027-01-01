use super::{intent, Storage};
use mon_core::operation::MaintenanceAdmission;
#[cfg(windows)]
use std::path::Path;

pub use super::tests::Fixture;

pub fn has_placement_history(storage: &Storage, package: &str) -> Result<bool, String> {
    crate::storage::model_placements::load_history(&storage.connection.lock().unwrap(), package)
        .map(|history| history.is_some())
}

pub fn try_meeting_count(storage: &Storage) -> Option<i64> {
    let db = storage.connection.try_lock().ok()?;
    Some(
        db.query_row("SELECT count(*) FROM meetings", [], |r| r.get(0))
            .unwrap(),
    )
}

pub fn try_ordinary_write(storage: &Storage) -> Option<rusqlite::Result<usize>> {
    let db = storage.connection.try_lock().ok()?;
    Some(db.execute("UPDATE meetings SET title=title", []))
}

pub fn prepare_removal(
    fixture: &Fixture,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    intent::prepare_mode(
        &fixture.storage,
        &fixture.root,
        operation,
        &fixture.package,
        &fixture.review,
        &fixture.preview()?.census_hash,
        false,
        admission,
        check,
        false,
        None,
    )
    .map(|_| ())
}

/// 製品と同じフォルダー単位の削除を受け付ける。
pub(in crate::storage) fn prepare_directory_removal(
    fixture: &Fixture,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    let snapshot = super::capture_directory(
        &fixture.storage,
        &fixture.root,
        &fixture.package,
        &fixture.review,
        check,
    )?;
    let census =
        mon_core::hash::sha256_hex(serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?);
    intent::prepare_mode(
        &fixture.storage,
        &fixture.root,
        operation,
        &fixture.package,
        &fixture.review,
        &census,
        false,
        admission,
        check,
        true,
        None,
    )
    .map(|_| ())
}

pub fn start_removal(
    storage: &Storage,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    intent::removal::start(storage, operation, admission, check).map(|_| ())
}

pub struct RemovalReceipt(intent::removal::Receipt);

impl RemovalReceipt {
    pub fn completed(&self) -> bool {
        self.0.completed()
    }
}

pub fn run_removal(
    storage: &Storage,
    operation: &str,
    admission: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
    event: &impl Fn(&str),
) -> Result<RemovalReceipt, String> {
    intent::removal::run_observed(storage, operation, admission, check, event).map(RemovalReceipt)
}

#[cfg(windows)]
pub struct OpenModelRoot(super::super::fs::Directory);

#[cfg(windows)]
impl OpenModelRoot {
    pub fn proof(&self) -> Result<impl Eq + std::fmt::Debug, String> {
        self.0.proof()
    }
}

#[cfg(windows)]
pub fn open_model_root(path: &Path) -> Result<OpenModelRoot, String> {
    super::super::fs::RootAnchor::directory(path).map(OpenModelRoot)
}
