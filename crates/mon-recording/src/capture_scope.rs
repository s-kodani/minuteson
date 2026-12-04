use serde::{Deserialize, Serialize};

pub use mon_storage::capture_scope::ApplicationIdentity;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CaptureScope {
    pub mode: String,
    pub application: Option<ApplicationIdentity>,
}
impl CaptureScope {
    pub fn validate(&self) -> Result<(), String> {
        match (self.mode.as_str(), self.application.as_ref()) {
            ("system", None) => Ok(()),
            ("application", Some(identity)) => identity.validate(),
            _ => Err("PC音声の取得範囲が不正です".into()),
        }
    }
}
