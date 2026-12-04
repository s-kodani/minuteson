//! Display-only recovery rows. The desktop owns the Tauri session around them.
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub session_id: String,
    pub meeting_id: String,
    pub meeting_title: String,
    pub phase: String,
    pub started_at_ms: Option<i64>,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub progress: Option<mon_core::observation::Progress>,
    pub no_audio: bool,
}
