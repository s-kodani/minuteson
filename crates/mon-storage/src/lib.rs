//! Durable meeting storage and the native admission around it.

pub(crate) use mon_core::observation as operation_observation;
pub(crate) use mon_media::audio;
pub(crate) use mon_media::capture_manifest;
pub(crate) use mon_media::clock as audio_clock;
pub(crate) use mon_media::import as audio_import;
pub(crate) use mon_media::input_levels;
#[cfg(any(unix, windows))]
pub(crate) use mon_media::recording_segments;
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
