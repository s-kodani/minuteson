#[cfg(test)]
mod clock;
pub(crate) mod commands;
#[cfg(test)]
mod meeting;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_media::audio::PREVIEW_FRAMES;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub use mon_media::playback::{AudioSpan, PlaybackMissingRange, PreparedAudio};
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_media::playback::{ClockAudio, MeetingAudio, MeetingIntervalAudio};
pub(crate) use mon_storage::playback::PlaybackPreparations;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub use mon_storage::playback::{encode_playback_packet, PlaybackInfo, PlaybackStore};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_packet_groups_samples_by_channel_in_little_endian() {
        let pcm = [0.25_f32, -0.5, -0.25, 0.75];
        let pcm: Vec<_> = pcm.into_iter().flat_map(f32::to_le_bytes).collect();
        let packet = encode_playback_packet(48_000, 2, 2, &pcm).unwrap();
        let header: Vec<_> = [48_000_u32, 2, 2]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let samples: Vec<_> = [0.25_f32, -0.25, -0.5, 0.75]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        assert_eq!(&packet[..12], header);
        assert_eq!(&packet[12..], samples);
    }

    #[test]
    fn playback_packet_rejects_invalid_shape() {
        for (channels, frames, bytes) in [
            (2, 2, 15),
            (2, 2, 8),
            (2, 1, 16),
            (1, 0, 0),
            (1, PREVIEW_FRAMES + 1, (PREVIEW_FRAMES as usize + 1) * 4),
            (0, 1, 0),
            (9, 1, 36),
        ] {
            assert!(encode_playback_packet(48_000, channels, frames, &vec![0; bytes]).is_err());
        }
    }

    #[test]
    fn playback_read_rejects_unknown_session() {
        let store = PlaybackStore::default();
        assert!(store
            .read("別のセッション", 0)
            .unwrap_err()
            .contains("セッションがありません"));
    }
}
