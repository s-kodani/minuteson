pub use super::diarization::publish_single_wav;
pub use super::transcription::pending_fixture as pending_recording;
use crate::storage::{imports, JobSnapshot, MinutesJobRequest, Storage};
pub use imports::tests::pending as pending_import;
use mon_media::import::{ImportManifest, ImportOptions};
use mon_models::engine::asr::AsrConfig;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub fn pending_configured_import(
    storage: &Storage,
    operation: &str,
    options: &ImportOptions,
) -> (imports::ImportSnapshot, PathBuf, ImportManifest) {
    imports::tests::pending_configured(storage, operation, options)
}

pub fn recorded_fixture(root: &Path, seconds: i64) -> (Storage, String, AsrConfig) {
    let (storage, meeting, config) = pending_recording(root, seconds);
    publish_single_wav(&storage, &meeting).unwrap();
    (storage, meeting, config)
}

pub fn enqueue_minutes_job(
    storage: &Storage,
    request: MinutesJobRequest,
    profile: Value,
    parameters: Value,
    total_units: Option<i64>,
) -> Result<JobSnapshot, String> {
    storage.enqueue_minutes_job(request, profile, parameters, total_units)
}

pub fn publication_state(storage: &Storage, analysis: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT publication_state FROM analysis_revisions WHERE id=?1",
            [analysis],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn redirect_diarization(storage: &Storage) -> rusqlite::Result<usize> {
    storage.connection.lock().unwrap().execute(
        "UPDATE analysis_flows SET diarization_job_id=transcription_job_id",
        [],
    )
}

pub fn reject_head(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_test_head BEFORE UPDATE OF current_analysis_id ON meetings BEGIN SELECT RAISE(ABORT,'synthetic head failure'); END;").unwrap();
}

pub fn reject_attach(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_flow_attach BEFORE UPDATE ON analysis_flows WHEN NEW.transcription_job_id IS NOT NULL BEGIN SELECT RAISE(ABORT,'attach failed'); END;").unwrap();
}

pub fn reject_regeneration_head(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_regeneration_head BEFORE UPDATE OF current_analysis_id ON meetings BEGIN SELECT RAISE(ABORT,'synthetic publication failure'); END;").unwrap();
}

pub fn allow_head(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_test_head")
        .unwrap();
}

pub fn allow_attach(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_flow_attach")
        .unwrap();
}

pub fn damage_flow_plan(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("DROP TRIGGER analysis_flow_plan_fixed; UPDATE analysis_flows SET plan_hash=printf('%064d',0)").unwrap();
}
