//! Local file import. Paths never become permanent analysis dependencies.
#[cfg(test)]
mod mp3;

#[cfg(test)]
// Windows の試験だけが使う。macOS の試験では参照しない。
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use mon_media::import::ImportManifest;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_media::import::{available_bytes, AudioInfo, ImportOptions};
#[cfg(test)]
pub(crate) use mon_recording::audio_import::import;
pub(crate) use mon_recording::audio_import::{import_configured, inspect, SelectedAudio};
