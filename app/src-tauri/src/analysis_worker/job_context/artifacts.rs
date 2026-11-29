use super::JobContext;
use crate::storage::FileAsset;
use std::path::{Path, PathBuf};

pub(crate) struct Artifacts<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn artifacts(&'a self) -> Artifacts<'a, 'job> {
        Artifacts(self)
    }
}

impl Artifacts<'_, '_> {
    pub(crate) fn attempt_directory(&self, id: &uuid::Uuid) -> Result<tempfile::TempDir, String> {
        let job = self
            .0
            .storage
            .analysis_job_directory(self.0.meeting_id(), self.0.job_id())?;
        // ジョブはスケジューラーが排他的に所有する。前回の未確定領域を回収してから試行する。
        for entry in std::fs::read_dir(&job).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            if entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("vad-"))
                .and_then(|suffix| suffix.get(..36))
                .is_some_and(|uuid| uuid::Uuid::parse_str(uuid).is_ok())
                && entry
                    .file_type()
                    .map_err(|error| error.to_string())?
                    .is_dir()
            {
                std::fs::remove_dir_all(entry.path()).map_err(|error| error.to_string())?;
            }
        }
        tempfile::Builder::new()
            .prefix(&format!("vad-{id}-"))
            .tempdir_in(job)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn unit_directory(&self, index: usize) -> Result<PathBuf, String> {
        self.0
            .storage
            .analysis_unit_directory(self.0.meeting_id(), self.0.job_id(), index)
    }

    pub(crate) fn register(&self, path: &Path, media_type: &str) -> Result<FileAsset, String> {
        self.0
            .storage
            .register_analysis_artifact(self.0.meeting_id(), path, media_type)
    }

    pub(crate) fn verify(&self, asset_id: &str, hash: &str) -> Result<(), String> {
        self.0
            .storage
            .verify_meeting_asset(self.0.meeting_id(), asset_id, hash)
    }

    pub(crate) fn read_analysis(&self, asset_id: &str, hash: &str) -> Result<Vec<u8>, String> {
        self.0
            .storage
            .read_analysis_result(self.0.meeting_id(), asset_id, hash)
    }

    pub(crate) fn verify_cancellable(
        &self,
        asset_id: &str,
        hash: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), String> {
        self.0.storage.verify_meeting_asset_cancellable(
            self.0.meeting_id(),
            asset_id,
            hash,
            cancelled,
        )
    }

    pub(crate) fn read(
        &self,
        asset_id: &str,
        hash: &str,
        media_type: &str,
        limit: u64,
    ) -> Result<Vec<u8>, String> {
        self.0.storage.read_inference_artifact(
            self.0.meeting_id(),
            asset_id,
            hash,
            media_type,
            limit,
        )
    }
}
