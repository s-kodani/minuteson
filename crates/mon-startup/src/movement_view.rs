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
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveReceipt {
    pub operation_id: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub restart_required: bool,
    pub delete_source: bool,
}
