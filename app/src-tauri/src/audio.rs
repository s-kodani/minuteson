#[cfg(all(test, windows))]
pub(crate) use mon_media::audio::reuse;
pub use mon_media::audio::VerifiedAudio;
pub(crate) use mon_media::audio::{
    flac, inspect_recorded_caf, inspect_recorded_wav, inspect_recorded_wav_bound, wave, PcmFormat,
    PlaybackWavCache, PREVIEW_FRAMES,
};

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use mon_media::test_support::caf_fixture;
}

#[cfg(test)]
mod playback_tests;
