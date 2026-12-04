//! Local file import. Paths never become permanent analysis dependencies.
#[cfg(test)]
mod mp3;

#[cfg(test)]
pub(crate) use mon_media::import::ImportManifest;
pub(crate) use mon_media::import::{
    available_bytes, is_cancellation_error, AudioInfo, ImportOptions,
};
#[cfg(test)]
pub(crate) use mon_recording::audio_import::import;
pub(crate) use mon_recording::audio_import::{import_configured, inspect, SelectedAudio};
