use super::*;
use serde_json::{from_value, json};

const OWNER: &str = "735027d4-a03e-43d3-830a-21e767dfaf88";

pub(crate) fn maximum_prefix() -> Prefix {
    // This tests admission-capacity geometry independently of disk size. The
    // production reader validates audio/receipts before this grouping runs.
    let stamp = Stamp {
        dev: 0,
        ino: 0,
        uid: 0,
        mode: 0,
        links: 1,
        size: 0,
        modified: (0, 0),
        changed: (0, 0),
        created: None,
    };
    let mut entries = Vec::new();
    let mut maps_total = 0_u32;
    for index in 0..MAX_SEGMENTS {
        let count = if index < 256 { 128_u32 } else { 1 };
        maps_total += count;
        let origin = i64::from(index) * 4_000_000_000;
        let frames = 64000_u64;
        let maps = (0..count)
            .map(|part| ClockSegment {
                source_frame_start: i64::from(part) * 64000 / i64::from(count),
                source_frame_end: i64::from(part + 1) * 64000 / i64::from(count),
                timeline_start_us: i64::from(part) * 4_000_000 / i64::from(count),
                timeline_end_us: i64::from(part + 1) * 4_000_000 / i64::from(count),
                mapping_json: "{\"schema_version\":1,\"method\":\"linear\"}".into(),
            })
            .collect::<Vec<_>>();
        let times = maps
            .iter()
            .map(|map| {
                json!({
                    "startNanoseconds": origin + map.timeline_start_us * 1000,
                    "endNanoseconds": origin + map.timeline_end_us * 1000,
                })
            })
            .collect::<Vec<_>>();
        entries.push(BoundEntry {
            entry: from_value(json!({
                "schemaVersion": 3,
                "sampleEncoding": "pcm16",
                "ownerId": OWNER,
                "lane": "microphone",
                "sequence": index + 1,
                "audioName": format!("raw-microphone-{:08}.caf", index + 1),
                "sourceFrameStart": u64::from(index) * frames,
                "frames": frames,
                "sampleRate": 16000,
                "channels": 1,
                "captureOriginNanoseconds": origin,
                "clockSegments": maps,
                "clockNanoseconds": times,
                "audioBytes": 68 + frames * 2,
                "audioSHA256": "a".repeat(64),
                "previousEntrySHA256": null,
            }))
            .unwrap(),
            json_stamp: stamp.clone(),
            audio_stamp: stamp.clone(),
        });
    }
    assert!(maps_total <= MAX_TOTAL_MAPS as u32);
    Prefix {
        directory: tempfile::tempfile().unwrap(),
        tip: from_value(json!({
            "schemaVersion": 2,
            "ownerId": OWNER,
            "lane": "microphone",
            "sealedSegments": MAX_SEGMENTS,
            "sealedFrames": u64::from(MAX_SEGMENTS) * 64000,
            "lastEntrySHA256": "a".repeat(64),
            "producerClosed": true,
        }))
        .unwrap(),
        tip_stamp: stamp,
        entries,
        truncated: false,
    }
}

#[test]
fn completed_grouping_fits_maximum_recording_and_dense_clocks_without_audio_allocation() {
    let prefix = maximum_prefix();
    let maps_total = prefix
        .entries
        .iter()
        .map(|entry| entry.entry.clock_segments.len())
        .sum::<usize>();
    let groups = prefix.flac_groups_with_seconds(0, 240).unwrap();
    assert!(groups.len() <= 1024);
    assert_eq!(
        groups.iter().map(|group| group.frames).sum::<u64>(),
        prefix.frames()
    );
    assert_eq!(
        groups
            .iter()
            .map(|group| group.clock_segments.len())
            .sum::<usize>(),
        maps_total
    );
    assert!(groups
        .iter()
        .all(|group| group.frames <= 240 * 16000 && group.clock_segments.len() <= 1024));
}
