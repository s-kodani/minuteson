//! Storage checks backed by an already selected, live startup placement.
#[cfg(any(test, feature = "test-support"))]
use super::backup::relocation::{control::ControlHandoff, NativeSnapshot};
use super::read_cache::Snapshot;
#[cfg(any(test, feature = "test-support"))]
use mon_native::fs::Metadata;
use mon_native::root_lease::placement::ContentGuard;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub operation_id: String,
    pub target: PathBuf,
    pub state: String,
    pub expected_paths: usize,
    pub owned_paths: usize,
    pub verified_paths: usize,
}

/// Verify the target while the startup owner still holds the placement lock.
#[cfg(any(test, feature = "test-support"))]
pub trait PlacementEvidence {
    fn verify(
        &self,
        snapshot: &NativeSnapshot<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String>;
    fn verify_handoff(
        &self,
        handoff: &ControlHandoff<'_, '_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String>;
    fn owned_path(&self, path: &str) -> Result<Option<Metadata>, String>;
    fn progress(&self) -> Result<Progress, String>;
}

/// Read installed history only through a selected placement and its retained lock.
pub trait HistoryAdmission {
    fn verify(&self) -> Result<(), String>;
    fn root(&self) -> &Path;
    fn read_snapshot(&self) -> Result<Snapshot, String>;
    fn models_root(&self) -> &Path;
    fn operation(&self) -> &str;
    fn native_hash(&self) -> &str;
    fn control_hash(&self) -> &str;
    fn source(&self) -> (&Path, (u64, u64, u64), (u64, u64, u64));
    fn control(&self) -> Result<String, String>;
    fn owned_directory(&self, path: &str) -> Result<(u64, u64, u64), String>;
    fn copied_file_hash(&self, path: &str) -> Result<&str, String>;
    fn owned_path(&self, path: &str, directory: bool) -> Result<(u64, u64, u64), String>;
}

/// Retain the startup checks while storage opens and inspects the recovered DB.
pub trait RecoveryAdmission {
    fn verify(&self) -> Result<(), String>;
    fn scratch_root(&self) -> PathBuf;
    fn pending(&self) -> bool;
    /// 開く接続でDB全体の検査が要るか。利用者の確認が残っていて、この起動で
    /// 同じ実体の写しを検査していないときだけ。
    fn requires_inspection(&self) -> bool;
    fn capture_content(&self) -> Result<ContentGuard, String>;
    fn previous_identities(&self) -> ((u64, u64, u64), (u64, u64, u64));
}
