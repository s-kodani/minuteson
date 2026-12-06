//! Integration coverage that requires the application's actual admission.
#[cfg(unix)]
mod analysis_flow;
#[cfg(any(target_os = "macos", windows))]
mod audio_cleanup;
mod audio_deletion;
#[cfg(any(unix, windows))]
mod automatic_deletion;
#[cfg(unix)]
mod desktop_hooks;
#[cfg(unix)]
mod diarization;
#[cfg(any(target_os = "macos", windows))]
mod flac_relocation;
#[cfg(target_os = "macos")]
mod flac_relocation_macos;
mod hosted_admission;
#[cfg(unix)]
mod markdown_generation;
mod meeting_access;
#[cfg(any(target_os = "macos", windows))]
mod model_download_preparation;
mod model_performance;
#[cfg(unix)]
mod post_analysis;
mod post_analysis_voice;
mod real_admission;
#[cfg(target_os = "macos")]
mod restore_history;
#[cfg(unix)]
mod retained;
mod speaker_completion;
mod voice;
mod voice_backup;
#[cfg(target_os = "macos")]
mod wav_relocation;
#[cfg(target_os = "windows")]
mod windows_parity;
