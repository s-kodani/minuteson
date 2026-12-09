#[cfg(all(test, windows))]
pub(crate) use mon_media::audio::reuse;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub use mon_media::audio::VerifiedAudio;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_media::audio::{flac, wave, PREVIEW_FRAMES};

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use mon_media::test_support::caf_fixture;
}

#[cfg(test)]
mod playback_tests;
