//! Integration coverage that requires the application's actual admission.
mod audio_deletion;
#[cfg(unix)]
mod automatic_deletion;
mod hosted_admission;
mod meeting_access;
mod model_performance;
mod post_analysis_voice;
mod real_admission;
mod speaker_completion;
mod voice;
mod voice_backup;
#[cfg(target_os = "windows")]
mod windows_parity;
