//! Audio formats and recording clock calculations.
use mon_core::observation as operation_observation;
use mon_native::fs as native_fs;
#[cfg(windows)]
use mon_native::windows_files;

pub mod audio;
pub mod capture_manifest;
pub mod clock;
pub mod import;
pub mod input_levels;
pub mod pcm;
pub mod playback;
#[cfg(any(unix, windows))]
pub mod recording_segments;
pub mod segments;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod wave;
