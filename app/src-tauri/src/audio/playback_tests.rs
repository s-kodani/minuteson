use super::{flac::write_segment, VerifiedAudio};
use mon_media::test_support::{caf_audio_fixture, caf_fixture, open_audio_fixture};
use std::{fs::File, path::Path};

fn saved(path: &Path, size: u64, hash: &str) -> Result<VerifiedAudio, String> {
    VerifiedAudio::open_saved_cancellable(
        File::open(path).unwrap(),
        size,
        hash,
        &crate::test_support::never_cancelled,
    )
}

fn prepared(audio: VerifiedAudio) -> crate::playback::PreparedAudio {
    let frames = audio.format.frames;
    crate::playback::PreparedAudio {
        clock: None,
        sample_rate: audio.format.sample_rate,
        channels: audio.format.channels,
        start_us: 0,
        end_us: (frames * 1_000_000 / u64::from(audio.format.sample_rate)) as i64,
        track_kind: "imported".into(),
        alignment: "unverified".into(),
        spans: vec![crate::playback::AudioSpan {
            audio: audio.into(),
            first_frame: 0,
            frames,
        }],
    }
}

#[test]
fn flac_playback_and_both_ai_wav_paths_match_verified_caf() {
    use crate::transcription::wave::{write_track, write_window};
    // Crosses PCM preview, FLAC block, and streamed WAV resampler boundaries.
    let root = tempfile::tempdir().unwrap();
    let frames = 48000 * 2 + 127;
    let (mut input, _) = caf_audio_fixture(root.path(), 48000, 2, frames);
    let path = root.path().join("managed.flac");
    write_segment(
        &mut input,
        0,
        frames as u64,
        &path,
        &crate::test_support::never_cancelled,
        &|_| {},
    )
    .unwrap();
    let mut caf = prepared(input);
    let mut flac = prepared(open_audio_fixture(&path).unwrap());
    for (start, count) in [(65530, 23), (0, 65536), (96000, 127)] {
        assert_eq!(
            caf.read_pcm(start, count).unwrap(),
            flac.read_pcm(start, count).unwrap()
        );
    }
    let caf_window = root.path().join("caf-window.wav");
    let flac_window = root.path().join("flac-window.wav");
    assert_eq!(
        write_window(
            &mut caf,
            4090,
            48000,
            &caf_window,
            &crate::test_support::never_cancelled
        )
        .unwrap(),
        write_window(
            &mut flac,
            4090,
            48000,
            &flac_window,
            &crate::test_support::never_cancelled
        )
        .unwrap(),
    );
    assert_eq!(
        std::fs::read(caf_window).unwrap(),
        std::fs::read(flac_window).unwrap()
    );
    let caf_track = root.path().join("caf-track.wav");
    let flac_track = root.path().join("flac-track.wav");
    assert_eq!(
        write_track(&mut caf, &caf_track, &crate::test_support::never_cancelled).unwrap(),
        write_track(
            &mut flac,
            &flac_track,
            &crate::test_support::never_cancelled
        )
        .unwrap()
    );
    assert_eq!(
        std::fs::read(caf_track).unwrap(),
        std::fs::read(flac_track).unwrap()
    );
    let store = crate::playback::PlaybackStore::default();
    let info = store.insert(flac).unwrap();
    assert_eq!(info.track_kind, "imported");
    assert_eq!(info.alignment, "unverified");
    let channels = info.channels as usize;
    for (first, count) in [(0, 65536), (65530, frames as u64 - 65530)] {
        let packet = store.read(&info.token, first).unwrap();
        let expected = caf.read_pcm(first, count).unwrap();
        let channel_bytes = count as usize * 4;
        assert_eq!(packet.len(), 12 + channels * channel_bytes);
        for (channel, plane) in packet[12..].chunks_exact(channel_bytes).enumerate() {
            for (actual, frame) in plane
                .chunks_exact(4)
                .zip(expected.chunks_exact(channels * 4))
            {
                let start = channel * 4;
                assert_eq!(actual, &frame[start..start + 4]);
            }
        }
    }
    store.close(&info.token).unwrap();
    assert!(store.read(&info.token, 0).is_err());
}

#[test]
fn tiny_saved_flac_can_rewind_after_eof_for_overlapping_resampling_reads() {
    let root = tempfile::tempdir().unwrap();
    let pcm: Vec<_> = (0..4410).flat_map(|_| 0.5_f32.to_le_bytes()).collect();
    let bytes = caf_fixture(44100, 1, 3, 32, 4, &pcm);
    let caf = root.path().join("constant.caf");
    std::fs::write(&caf, &bytes).unwrap();
    let mut input = open_audio_fixture(&caf).unwrap();
    let path = root.path().join("tiny.flac");
    let info = write_segment(
        &mut input,
        0,
        4410,
        &path,
        &crate::test_support::never_cancelled,
        &|_| {},
    )
    .unwrap();
    let open = || saved(&path, info.size, &info.sha256).unwrap();
    let store = crate::playback::PlaybackStore::default();
    let audio = crate::playback::MeetingAudio::new(vec![prepared(open())], 100000).unwrap();
    let full = store.insert_meeting(audio).unwrap();
    let initial = store.read(&full.token, 0).unwrap();
    for first in [593, 0, 3000, 593] {
        let again = store.read(&full.token, first).unwrap();
        assert_eq!(&again[12..], &initial[12 + first as usize * 4..]);
    }
    let source = crate::playback::MeetingAudio::new(vec![prepared(open())], 100000).unwrap();
    let interval = crate::playback::MeetingIntervalAudio::new(source, 12345, 87654).unwrap();
    let sliced = store.insert_interval(interval).unwrap();
    let first = crate::audio_clock::frame_at(12345, 48000).unwrap() as usize;
    assert_eq!(
        &store.read(&sliced.token, 0).unwrap()[12..],
        &initial[12 + first * 4..12 + (first + sliced.total_frames as usize) * 4]
    );
}
