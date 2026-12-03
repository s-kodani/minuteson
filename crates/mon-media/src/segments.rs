//! Recording segment receipt formats and metadata validation.
use crate::clock::{ClockChunk, ClockLayout, ClockSegment};
use mon_core::capture::limits::{MAX_SEGMENTS, SAFE_INTEGER as SAFE};
use mon_core::hash::is_sha256_hex;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Microphone,
    System,
}
impl Lane {
    pub fn name(self) -> &'static str {
        match self {
            Self::Microphone => "microphone",
            Self::System => "system",
        }
    }
    pub fn tip_name(self) -> String {
        format!("raw-{}.json", self.name())
    }
    pub fn name_at(self, sequence: u32, extension: &str) -> String {
        format!("raw-{}-{sequence:08}.{extension}", self.name())
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Status {
    schema_version: u32,
    owner_id: String,
    lane: String,
    sealed_segments: u32,
    sealed_frames: u64,
    #[serde(rename = "lastEntrySHA256")]
    last_entry_sha256: Option<String>,
    producer_closed: bool,
    failure: Option<String>,
}
impl Status {
    /// A bounded decoding envelope, never proof of PCM, closure or consent.
    pub fn capacity_owner(&self, owner: &str, lane: Lane) -> bool {
        self.schema_version == 2
            && self.owner_id == owner
            && self.lane == lane.name()
            && valid_extent(
                self.sealed_segments,
                self.sealed_frames,
                self.last_entry_sha256.as_deref(),
            )
    }
    pub fn agrees_with_completed(&self, tip: &Tip, frames: u64) -> bool {
        frames > 0 && self.agrees_with_closed(tip, frames)
    }
    pub fn agrees_with_unreceived(&self, tip: &Tip) -> bool {
        self.agrees_with_closed(tip, 0)
    }
    fn agrees_with_closed(&self, tip: &Tip, frames: u64) -> bool {
        self.schema_version == 2
            && self.owner_id == tip.owner_id
            && self.lane == tip.lane
            && self.sealed_segments == tip.sealed_segments
            && self.sealed_frames == tip.sealed_frames
            && self.sealed_frames == frames
            && self.last_entry_sha256 == tip.last_entry_sha256
            && self.producer_closed
            && tip.producer_closed
            && self.failure.is_none()
    }
}

#[derive(Clone, Debug, serde::Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Tip {
    schema_version: u32,
    owner_id: String,
    pub lane: String,
    pub sealed_segments: u32,
    pub sealed_frames: u64,
    #[serde(rename = "lastEntrySHA256")]
    pub last_entry_sha256: Option<String>,
    pub producer_closed: bool,
}
impl Tip {
    pub fn is_valid_for(&self, owner: &str, lane: Lane) -> bool {
        self.schema_version == 2
            && self.owner_id == owner
            && self.lane == lane.name()
            && valid_extent(
                self.sealed_segments,
                self.sealed_frames,
                self.last_entry_sha256.as_deref(),
            )
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    pub schema_version: u32,
    #[serde(default)]
    sample_encoding: Option<String>,
    owner_id: String,
    lane: String,
    pub sequence: u32,
    pub audio_name: String,
    pub source_frame_start: u64,
    pub frames: u64,
    pub sample_rate: u32,
    pub channels: u32,
    pub capture_origin_nanoseconds: i64,
    pub clock_segments: Vec<ClockSegment>,
    pub clock_nanoseconds: Vec<Endpoints>,
    pub audio_bytes: u64,
    #[serde(rename = "audioSHA256")]
    pub audio_sha256: String,
    #[serde(rename = "previousEntrySHA256")]
    previous_entry_sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Endpoints {
    pub start_nanoseconds: i64,
    pub end_nanoseconds: i64,
}

impl Entry {
    pub fn validate(
        &self,
        owner: &str,
        lane: Lane,
        sequence: u32,
        frames: u64,
        previous_hash: Option<&str>,
    ) -> Result<(), String> {
        if self.owner_id != owner
            || self.lane != lane.name()
            || self.sequence != sequence
            || self.audio_name != lane.name_at(sequence, "caf")
            || self.source_frame_start != frames
            || self.frames == 0
            || self.frames > u64::from(self.sample_rate) * 17 / 4
            || !(8_000..=384_000).contains(&self.sample_rate)
            || !(1..=8).contains(&self.channels)
            || self.capture_origin_nanoseconds < 0
            || self.previous_entry_sha256.as_deref() != previous_hash
            || !is_sha256_hex(&self.audio_sha256)
            || mon_core::capture::legacy_pcm::audio_bytes(
                self.schema_version,
                self.sample_encoding.as_deref(),
                self.sample_rate,
                self.channels,
                self.frames,
            ) != Some(self.audio_bytes)
            || self.clock_segments.is_empty()
            || self.clock_segments.len() > 1024
            || self.clock_nanoseconds.len() != self.clock_segments.len()
        {
            return Err("原音声セグメントの所属・連番・形式・確定証拠が不正です".into());
        }
        let end = self.clock_segments.last().unwrap().timeline_end_us;
        if self.clock_segments[0].timeline_start_us != 0 || end > SAFE as i64 {
            return Err("原音声セグメントの取得時計の原点または範囲が不正です".into());
        }
        ClockLayout::new(
            &[ClockChunk {
                frames: self.frames as i64,
                start_us: 0,
                end_us: end,
                segments: &self.clock_segments,
            }],
            self.sample_rate,
        )?;
        let mut previous_end = None;
        for (map, clock) in self.clock_segments.iter().zip(&self.clock_nanoseconds) {
            if clock.start_nanoseconds < self.capture_origin_nanoseconds
                || clock.end_nanoseconds <= clock.start_nanoseconds
                || previous_end.is_some_and(|end| end > clock.start_nanoseconds)
                || (clock.start_nanoseconds - self.capture_origin_nanoseconds) / 1000
                    != map.timeline_start_us
                || (clock.end_nanoseconds - self.capture_origin_nanoseconds) / 1000
                    != map.timeline_end_us
            {
                return Err("原音声の測定境界と時刻対応が一致しません".into());
            }
            previous_end = Some(clock.end_nanoseconds);
        }
        self.capture_origin_nanoseconds
            .checked_add(end.checked_mul(1000).ok_or("原音声の時刻が範囲外です")?)
            .ok_or("原音声の時刻が範囲外です")?;
        Ok(())
    }
}

fn valid_extent(segments: u32, frames: u64, hash: Option<&str>) -> bool {
    segments <= MAX_SEGMENTS
        && frames <= SAFE
        && if segments == 0 {
            frames == 0 && hash.is_none()
        } else {
            frames > 0 && hash.is_some_and(is_sha256_hex)
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_status_rejects_inconsistent_fields() {
        let tip = Tip {
            schema_version: 2,
            owner_id: "735027d4-a03e-43d3-830a-21e767dfaf88".into(),
            lane: Lane::Microphone.name().into(),
            sealed_segments: 2,
            sealed_frames: 34_000,
            last_entry_sha256: Some("a".repeat(64)),
            producer_closed: true,
        };
        let matching_status = || Status {
            schema_version: tip.schema_version,
            owner_id: tip.owner_id.clone(),
            lane: tip.lane.clone(),
            sealed_segments: tip.sealed_segments,
            sealed_frames: tip.sealed_frames,
            last_entry_sha256: tip.last_entry_sha256.clone(),
            producer_closed: tip.producer_closed,
            failure: None,
        };
        assert!(matching_status().agrees_with_completed(&tip, 34_000));

        let changes: [(&str, fn(&mut Status)); 6] = [
            ("last_entry_sha256", |s| {
                s.last_entry_sha256 = Some("0".repeat(64))
            }),
            ("sealed_frames", |s| s.sealed_frames -= 1),
            ("owner_id", |s| {
                s.owner_id = "e25efdcc-b0d2-4fe0-bfed-976330429f9b".into()
            }),
            ("producer_closed", |s| s.producer_closed = false),
            ("failure", |s| s.failure = Some("sync failed".into())),
            ("schema_version", |s| s.schema_version = 1),
        ];
        for (field, change) in changes {
            let mut status = matching_status();
            change(&mut status);
            assert!(!status.agrees_with_completed(&tip, 34_000), "{field}");
        }
    }
}
