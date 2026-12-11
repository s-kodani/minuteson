//! Initial model acquisition without the desktop shell: the resources shipped with
//! the app and the official choices built from them, the bounded download into
//! native-owned staging, and the managed placement of a completed download.

pub mod model_download;
pub mod model_official_catalog;
#[cfg(any(target_os = "macos", test))]
pub mod model_whisper_catalog;
#[cfg(windows)]
pub mod windows_runtime;

#[cfg(any(windows, all(test, target_os = "macos")))]
use mon_processing::local_engine;

use mon_models::package as model_inspection;
use mon_native::fs as native_fs;
#[cfg(all(windows, any(test, feature = "test-support")))]
use mon_native::windows_files;
use mon_storage::storage;

mod model_download_recipe {
    #[cfg(test)]
    pub(crate) use mon_models::recipe::ArchiveMember;
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) use mon_models::recipe::DownloadOrigin;
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) use mon_models::recipe::BUNDLED_WHISPER;
    #[cfg(windows)]
    pub(crate) use mon_models::recipe::BUNDLED_WINDOWS;
    // macOS の Whisper の定義と、試験が使う。
    #[cfg(any(target_os = "macos", test))]
    pub(crate) use mon_models::recipe::DownloadSource;
    pub(crate) use mon_models::recipe::{is_bundled, validate_url, Recipe, RecipeExt, MAX_RECIPE};
    pub(crate) use mon_models::recipe_review::{RecipeReviewExt, Review};
}

mod model_license {
    pub(crate) use mon_models::license::{
        embedded_download_notice, official_summary, LicenseSummary,
    };
}

mod model_placement {
    pub(crate) use mon_models::placement::files::{fs, DirectoryIdentity};
    #[cfg(test)]
    pub(crate) use mon_models::placement::ModelFileIdentity;
    pub(crate) use mon_models::placement::{CatalogEntry, PlacementReceipt, PlacementRecord};
    #[cfg(test)]
    pub(crate) use mon_storage::model_placement::place_reviewed;
}

// The ignored real-asset trials in `model_download` run the real startup, import,
// transcription, trial and apply paths.
#[cfg(all(test, target_os = "macos"))]
mod model_application {
    pub(crate) use mon_storage::storage::model_application::{apply, preview};
}
#[cfg(all(test, target_os = "macos"))]
mod model_compatibility {
    pub(crate) use mon_models::compatibility::CheckState;
    pub(crate) use mon_processing::model_compatibility::check;
}
#[cfg(all(test, target_os = "macos"))]
use mon_processing::transcription;
#[cfg(all(test, target_os = "macos"))]
use mon_recording::audio_import;
#[cfg(all(test, target_os = "macos"))]
use mon_startup::bootstrap;

#[cfg(all(test, target_os = "macos"))]
mod test_support {
    pub(crate) use mon_storage::test_support::never_cancelled;
}
