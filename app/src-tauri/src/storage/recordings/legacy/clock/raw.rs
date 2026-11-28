//! 旧原音声の確定範囲と時計対応を照合する。
use super::{CaptureManifest, CaptureTrack, ClockSegment};
use crate::recording_segments::{FlacGroup, Prefix};

/// Validate sealed capture evidence without producing an intermediate FLAC.
/// The authoritative maps are used for the one final WAV instead.
pub(in crate::storage::recordings::legacy) fn canonical_maps(
    manifest: &CaptureManifest,
    prefixes: &[Prefix],
) -> Result<(Vec<ClockSegment>, Vec<ClockSegment>), String> {
    let active: Vec<_> = prefixes.iter().filter(|p| p.frames() > 0).collect();
    let origin = active
        .iter()
        .map(|p| p.first_capture_nanoseconds())
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .min()
        .ok_or("保存音声がありません")?;
    let mut mic = Vec::new();
    let mut system = Vec::new();
    for prefix in active {
        let track = match prefix.lane() {
            crate::recording_segments::Lane::Microphone => &manifest.microphone,
            crate::recording_segments::Lane::System => &manifest.system,
        };
        let parts = groups(
            prefix,
            origin,
            track,
            manifest.clock_mapping_source.as_deref() == Some("sealed_raw_v1"),
        )?;
        let target = match prefix.lane() {
            crate::recording_segments::Lane::Microphone => &mut mic,
            crate::recording_segments::Lane::System => &mut system,
        };
        let mut frames = 0;
        for part in parts {
            for mut map in part.clock_segments {
                map.source_frame_start += frames;
                map.source_frame_end += frames;
                target.push(map);
            }
            frames += part.frames as i64;
        }
    }
    Ok((mic, system))
}

fn groups(
    prefix: &Prefix,
    origin: i64,
    track: &CaptureTrack,
    canonical: bool,
) -> Result<Vec<FlacGroup>, String> {
    let groups = prefix.flac_groups_with_seconds(origin, 240)?;
    if groups.is_empty() || groups.len() > 1024 {
        return Err("最終FLAC区間数が対応範囲外です".into());
    }
    let mut maps = Vec::new();
    let mut frames = 0;
    for group in &groups {
        for map in &group.clock_segments {
            let mut map = map.clone();
            map.source_frame_start += frames;
            map.source_frame_end += frames;
            maps.push(map);
        }
        frames += group.frames as i64;
    }
    let global = track.validated_timeline(true)?;
    if frames != track.frames {
        return Err("原音声のフレーム数と録音manifestが一致しません".into());
    }
    verify_maps(&maps, global.segments, track.sample_rate.unwrap() as u32)?;
    if canonical && maps != global.segments {
        return Err("原音声と録音全体の共通時計対応が一致しません".into());
    }
    Ok(groups)
}

#[derive(Debug, PartialEq, Eq)]
enum MapMismatch {
    Bounds,
    Frames,
    Clock,
    Coverage,
}
impl From<MapMismatch> for String {
    fn from(value: MapMismatch) -> Self {
        match value {
            MapMismatch::Bounds => "原音声と録音全体の取得時刻・欠損が一致しません",
            MapMismatch::Frames => "原音声と録音全体のフレーム対応が不正です",
            MapMismatch::Clock => "原音声と録音全体の時計変換が一致しません",
            MapMismatch::Coverage => "原音声の時計対応が録音全体を覆っていません",
        }
        .into()
    }
}

/// Both compressors describe the same physical source frames. Keep every
/// gap exactly; permit only the combined, specified one-frame compression
/// error of their independent affine fits, never nominal-rate replacement.
fn verify_maps(
    raw: &[ClockSegment],
    global: &[ClockSegment],
    rate: u32,
) -> Result<(), MapMismatch> {
    fn gaps(maps: &[ClockSegment]) -> Vec<(i64, i64, i64)> {
        maps.windows(2)
            .filter_map(|pair| {
                (pair[0].timeline_end_us < pair[1].timeline_start_us).then_some((
                    pair[0].source_frame_end,
                    pair[0].timeline_end_us,
                    pair[1].timeline_start_us,
                ))
            })
            .collect()
    }
    if raw.is_empty()
        || global.is_empty()
        || raw[0].timeline_start_us != global[0].timeline_start_us
        || raw.last().unwrap().timeline_end_us != global.last().unwrap().timeline_end_us
        || raw.last().unwrap().source_frame_end != global.last().unwrap().source_frame_end
        || gaps(raw) != gaps(global)
    {
        return Err(MapMismatch::Bounds);
    }
    fn at(map: &ClockSegment, frame: i64) -> (i128, i128) {
        let length = i128::from(map.source_frame_end - map.source_frame_start);
        (
            i128::from(map.timeline_start_us) * length
                + i128::from(frame - map.source_frame_start)
                    * i128::from(map.timeline_end_us - map.timeline_start_us),
            length,
        )
    }
    let tolerance = i128::from(2_000_000_u32.div_ceil(rate) + 2);
    let (mut r, mut g) = (0, 0);
    while r < raw.len() && g < global.len() {
        let first = raw[r].source_frame_start.max(global[g].source_frame_start);
        let last = raw[r].source_frame_end.min(global[g].source_frame_end);
        if last <= first {
            return Err(MapMismatch::Frames);
        }
        for frame in [first, last] {
            let (a, ad) = at(&raw[r], frame);
            let (b, bd) = at(&global[g], frame);
            if (a * bd - b * ad).abs() > tolerance * ad * bd {
                return Err(MapMismatch::Clock);
            }
        }
        if raw[r].source_frame_end == last {
            r += 1;
        }
        if global[g].source_frame_end == last {
            g += 1;
        }
    }
    if r != raw.len() || g != global.len() {
        return Err(MapMismatch::Coverage);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completed_canonical_maps_accept_the_full_raw_recording_capacity() {
        let prefix = crate::recording_segments::maximum_prefix();
        let expected: Vec<_> = prefix
            .entries()
            .flat_map(|entry| {
                entry
                    .clock_segments
                    .iter()
                    .map(|part| {
                        let mut part = part.clone();
                        part.source_frame_start += entry.source_frame_start as i64;
                        part.source_frame_end += entry.source_frame_start as i64;
                        part.timeline_start_us += entry.capture_origin_nanoseconds / 1000;
                        part.timeline_end_us += entry.capture_origin_nanoseconds / 1000;
                        part
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let owner = "735027d4-a03e-43d3-830a-21e767dfaf88";
        let manifest: CaptureManifest = serde_json::from_value(json!({
            "schemaVersion":4,"captureMode":"system","backend":"wasapi","targetPIDs":[],
            "state":"saved","errors":[],"recordingOwnerId":owner,"clockMappingSource":"sealed_raw_v1",
            "microphone":{"frames":prefix.frames(),"sampleRate":16000,"channels":1,"appendFailures":0,
                "clockSegments":expected,"rawSegments":{"schemaVersion":2,"ownerId":owner,"lane":"microphone",
                    "sealedSegments":prefix.entries().len(),"sealedFrames":prefix.frames(),"lastEntrySHA256":"a".repeat(64),"producerClosed":true,"failure":null}},
            "system":{"frames":0,"appendFailures":0,"clockSegments":[]},"systemAudioUnreceived":true
        })).unwrap();
        let (actual, system) = canonical_maps(&manifest, &[prefix]).unwrap();
        assert_eq!(actual, expected);
        assert!(system.is_empty());
    }
}
