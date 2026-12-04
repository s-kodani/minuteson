use serde::Serialize;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MovePreview {
    pub confirmation_id: String,
    pub operation_id: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub meeting_count: usize,
    pub file_count: Option<usize>,
    pub required_bytes: u64,
    pub available_bytes: u64,
    pub pending: bool,
    pub resume_allowed: bool,
    pub resume_reason: Option<String>,
    pub copied_paths: Option<usize>,
    pub expected_paths: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveReceipt {
    pub operation_id: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub restart_required: bool,
    pub retained: bool,
    pub delete_source: bool,
}
