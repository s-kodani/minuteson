//! Integration coverage that requires the application's actual controllers.

mod hosted_admission;
pub(crate) mod real_admission;

#[cfg(all(test, unix))]
mod desktop_hooks;
#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(all(test, unix))]
mod retained;

mod meeting_access;
#[cfg(target_os = "windows")]
mod windows_parity;

#[cfg(any(target_os = "macos", windows))]
mod flac_relocation;

#[cfg(any(target_os = "macos", windows))]
mod audio_cleanup;

mod speaker_completion;

mod model_performance;

mod voice;

mod post_analysis_voice;

#[cfg(target_os = "macos")]
mod restore_history;

mod voice_backup;

mod audio_deletion;

#[cfg(unix)]
pub(crate) mod markdown_generation;

#[cfg(unix)]
pub(crate) mod diarization;

#[cfg(unix)]
mod automatic_deletion;

#[cfg(target_os = "macos")]
mod flac_relocation_macos;

#[cfg(target_os = "macos")]
mod wav_relocation;

#[cfg(unix)]
mod analysis_flow;

#[cfg(unix)]
mod post_analysis;
