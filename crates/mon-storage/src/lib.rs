//! Durable meeting storage and the native admission around it.

// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_core::observation as operation_observation;
pub(crate) use mon_media::audio;
pub(crate) use mon_media::capture_manifest;
pub(crate) use mon_media::clock as audio_clock;
pub(crate) use mon_media::import as audio_import;
pub(crate) use mon_media::input_levels;
#[cfg(any(unix, windows))]
pub(crate) use mon_media::recording_segments;
// 試験でだけ使う。
#[cfg(any(test, feature = "test-support"))]
pub(crate) use mon_models::package as model_inspection;
pub(crate) use mon_native::fs as native_fs;
#[cfg(windows)]
pub(crate) use mon_native::windows_files;

pub mod audio_finalization;
pub mod capture_scope;
pub mod current_formats;
pub mod model_placement;
pub mod playback;
pub mod recording_recovery;
pub mod storage;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(any(test, feature = "test-support"))]
pub mod analysis_worker {
    pub use crate::test_support::admission::Controller as AnalysisController;

    pub mod data_maintenance {
        pub use crate::test_support::admission::Lease as DataMaintenanceLease;
    }
}

/// Stand-ins that forward retained storage tests to the implementations above this
/// crate. The product build does not enable `test-support`, so these modules stay
/// out of the app binary.
#[cfg(all(feature = "test-support", unix))]
pub mod desktop_suite;
#[cfg(all(feature = "test-support", target_os = "macos"))]
pub(crate) use desktop_suite::bootstrap;
#[cfg(all(feature = "test-support", unix))]
pub(crate) use desktop_suite::{
    analysis_flow, diarization, generation, local_engine, model_application, model_compatibility,
    transcription,
};
