//! Integration coverage that requires the application's actual controllers.

#[cfg(unix)]
pub(crate) mod real_admission;

#[cfg(all(test, unix))]
mod desktop_hooks;
#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(all(test, unix))]
mod retained;

#[cfg(any(target_os = "macos", windows))]
mod flac_relocation;

#[cfg(any(target_os = "macos", windows))]
mod audio_cleanup;

#[cfg(target_os = "macos")]
mod restore_history;

#[cfg(unix)]
pub(crate) mod markdown_generation;

#[cfg(unix)]
pub(crate) mod diarization;

#[cfg(target_os = "macos")]
mod flac_relocation_macos;

#[cfg(target_os = "macos")]
mod wav_relocation;

#[cfg(unix)]
mod analysis_flow;

#[cfg(unix)]
mod post_analysis;
