//! Evidence of unfinished data work. Automatic recovery and storage moves read it.
#[cfg(any(test, feature = "test-support"))]
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Scratch,
    RestoreAddition,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub source: Source,
    pub operation_id: String,
    pub paths: Vec<String>,
    pub registered_paths: usize,
    pub reason: String,
    pub retained: bool,
}
// 製品の自動の回収は `intent_hash` だけを使う。ほかは確認つきの回収（テストだけ）が使う。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
pub(super) struct Evidence {
    pub item: Item,
    pub state: String,
    pub intent_hash: String,
    pub status_hash: String,
    pub live: bool,
}
#[cfg(any(test, feature = "test-support"))]
mod confirmation;
#[cfg(any(test, feature = "test-support"))]
pub use confirmation::*;

#[cfg(all(any(test, feature = "test-support"), any(target_os = "macos", windows)))]
pub mod test_support {
    use super::{Listing, Prepared, Storage};
    pub use super::{Outcome, Source};

    pub fn recovery_listing(storage: &Storage) -> Result<Listing, String> {
        storage.recovery_listing()
    }

    pub fn prepare_recovery(
        storage: &Storage,
        source: Source,
        id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Prepared, String> {
        storage.prepare_recovery(source, id, cancelled)
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests;
