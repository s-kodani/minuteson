//! Identity of an explicitly selected capture application.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ApplicationIdentity {
    pub pid: i32,
    pub bundle_identifier: String,
    pub launch_time_us: i64,
}

impl ApplicationIdentity {
    pub fn validate(&self) -> Result<(), String> {
        if self.pid <= 0
            || !crate::storage::valid_microphone_uid(&self.bundle_identifier)
            || !(1..=9_007_199_254_740_991).contains(&self.launch_time_us)
        {
            return Err("録音対象アプリの識別情報が不正です".into());
        }
        Ok(())
    }
}
