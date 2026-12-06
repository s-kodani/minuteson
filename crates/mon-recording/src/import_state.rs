//! The main window's single file import, as observed by recording admission.
use mon_core::observation::Progress;
use mon_media::import::{is_cancellation_error, AudioInfo};
use mon_storage::storage::imports::ImportSnapshot;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub revision: u64,
    pub phase: String,
    pub busy: bool,
    pub recording_blocked: bool,
    pub token: Option<String>,
    pub file_name: Option<String>,
    pub info: Option<AudioInfo>,
    pub source_bytes: Option<u64>,
    pub required_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub completed: u64,
    pub progress: Option<Progress>,
    pub saved: Option<ImportSnapshot>,
    pub error_message: Option<String>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            phase: "idle".into(),
            busy: false,
            recording_blocked: false,
            token: None,
            file_name: None,
            info: None,
            source_bytes: None,
            required_bytes: None,
            available_bytes: None,
            completed: 0,
            progress: None,
            saved: None,
            error_message: None,
        }
    }
}
impl Snapshot {
    pub fn mark_cancelled(&mut self) {
        self.phase = "cancelled".into();
        self.error_message = None;
    }

    pub fn finish_error(&mut self, error: String, cancel_requested: bool) {
        if cancel_requested && is_cancellation_error(&error) {
            self.mark_cancelled();
        } else {
            self.phase = "failed".into();
            self.error_message = Some(error);
        }
    }
}
