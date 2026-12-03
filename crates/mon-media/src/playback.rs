use crate::audio::PREVIEW_FRAMES;
use serde::Serialize;

mod clock;
mod meeting;
mod span;
pub use clock::ClockAudio;
pub use meeting::{MeetingAudio, MeetingIntervalAudio};
pub use span::{SpanAudio, SpanCache};

pub struct AudioSpan {
    pub audio: SpanAudio,
    pub first_frame: u64,
    pub frames: u64,
}

pub struct PreparedAudio {
    pub sample_rate: u32,
    pub channels: u32,
    pub start_us: i64,
    pub end_us: i64,
    pub track_kind: String,
    pub alignment: String,
    pub spans: Vec<AudioSpan>,
    pub clock: Option<ClockAudio>,
}

impl PreparedAudio {
    pub fn total_frames(&self) -> u64 {
        self.clock.as_ref().map_or_else(
            || self.spans.iter().map(|span| span.frames).sum(),
            |clock| clock.frames,
        )
    }

    pub fn read_pcm(&mut self, offset: u64, frames: u64) -> Result<Vec<u8>, String> {
        if frames == 0
            || frames > PREVIEW_FRAMES
            || offset
                .checked_add(frames)
                .is_none_or(|end| end > self.total_frames())
        {
            return Err("音声の読出し範囲が不正です".into());
        }
        match &mut self.clock {
            Some(clock) => clock.read(
                &mut self.spans,
                self.channels,
                self.sample_rate,
                clock.first_output + offset,
                frames,
            ),
            None => clock::read_raw(&mut self.spans, self.channels, offset, frames),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackMissingRange {
    pub track_kind: String,
    pub start_us: i64,
    pub end_us: i64,
    pub start_frame: u64,
    pub end_frame: u64,
    pub reason_code: String,
}

impl PlaybackMissingRange {
    pub fn new(
        kind: &str,
        start: i64,
        end: i64,
        reason: &str,
        total_us: i64,
    ) -> Result<Self, String> {
        Self::at_rate(kind, start, end, reason, total_us, meeting::MEETING_RATE)
    }
    pub fn at_rate(
        kind: &str,
        start: i64,
        end: i64,
        reason: &str,
        total_us: i64,
        rate: u32,
    ) -> Result<Self, String> {
        if !matches!(rate, 16000 | 48000)
            || !matches!(kind, "mic" | "system" | "imported" | "processed")
            || start < 0
            || end <= start
            || end > total_us
            || reason.is_empty()
            || reason.len() > 256
            || reason.chars().any(char::is_control)
        {
            return Err("会議音声の欠損記録が不正です".into());
        }
        let start_frame = u64::try_from(start as u128 * u128::from(rate) / 1000000)
            .map_err(|_| "欠損位置が範囲外です")?;
        let end_frame = crate::clock::frame_at(end, rate)?;
        Ok(Self {
            track_kind: kind.into(),
            start_us: start,
            end_us: end,
            start_frame,
            end_frame,
            reason_code: reason.into(),
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
pub use meeting::output_frame;
