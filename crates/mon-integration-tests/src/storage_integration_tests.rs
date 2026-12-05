//! Integration coverage that requires the application's actual admission.
#[cfg(any(target_os = "macos", windows))]
mod audio_cleanup;
mod audio_deletion;
#[cfg(unix)]
mod automatic_deletion;
#[cfg(any(target_os = "macos", windows))]
mod flac_relocation;
#[cfg(target_os = "macos")]
mod flac_relocation_macos;
mod hosted_admission;
mod meeting_access;
mod model_performance;
mod post_analysis_voice;
mod real_admission;
#[cfg(target_os = "macos")]
mod restore_history;
mod speaker_completion;
mod voice;
mod voice_backup;
#[cfg(target_os = "macos")]
mod wav_relocation;
#[cfg(target_os = "windows")]
mod windows_parity;
