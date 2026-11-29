//! 全体入力と連続VADのジョブに使うプロセス内の実行契約。

use std::num::NonZeroU64;
use uuid::Uuid;

pub(super) use crate::current_formats::ContinuousMode as Mode;

pub(super) struct Attempt {
    pub(super) id: Uuid,
    pub(super) mode: Mode,
    pub(super) input_frames: NonZeroU64,
    pub(super) max_output_bytes: NonZeroU64,
    cancel_requested: bool,
}

pub(super) enum Progress {
    Preparing,
    InputFrames(u64),
    ReazonSpeechVad {
        consumed_input_frames: u64,
        #[allow(dead_code)] // 発話数は ReazonSpeech アダプターの通知検査で扱う。
        finalized_utterances: u64,
    },
    // VADの使用時は、無音を除いたデコーダー内での進捗になり得る。
    WhisperDecodePercent(u8),
}

pub(super) enum Event {
    Progress(Progress),
    // このメタデータを検証してから、出力ファイルと内容を検証する。
    Finished {
        consumed_input_frames: u64,
        output_bytes: u64,
    },
    Cancelled,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InvalidEvent {
    StaleAttempt,
    UnexpectedCancellationState,
    InvalidProgress,
    InvalidOutput,
}

impl Attempt {
    pub(super) fn new(mode: Mode, input_frames: NonZeroU64, max_output_bytes: NonZeroU64) -> Self {
        Self {
            id: Uuid::new_v4(),
            mode,
            input_frames,
            max_output_bytes,
            cancel_requested: false,
        }
    }

    pub(super) fn request_cancel(&mut self) {
        self.cancel_requested = true;
    }

    pub(super) fn validate(&self, attempt_id: Uuid, event: Event) -> Result<(), InvalidEvent> {
        if attempt_id != self.id {
            return Err(InvalidEvent::StaleAttempt);
        }
        if self.cancel_requested != matches!(event, Event::Cancelled) {
            return Err(InvalidEvent::UnexpectedCancellationState);
        }
        match event {
            Event::Progress(Progress::InputFrames(frames)) if frames > self.input_frames.get() => {
                Err(InvalidEvent::InvalidProgress)
            }
            Event::Progress(Progress::ReazonSpeechVad {
                consumed_input_frames,
                ..
            }) if self.mode != Mode::ReazonSpeechContinuousVad
                || consumed_input_frames > self.input_frames.get() =>
            {
                Err(InvalidEvent::InvalidProgress)
            }
            Event::Progress(Progress::WhisperDecodePercent(percent))
                if percent > 100 || self.mode != Mode::WhisperWholeInput =>
            {
                Err(InvalidEvent::InvalidProgress)
            }
            Event::Finished {
                consumed_input_frames,
                output_bytes,
            } if consumed_input_frames != self.input_frames.get()
                || !(1..=self.max_output_bytes.get()).contains(&output_bytes) =>
            {
                Err(InvalidEvent::InvalidOutput)
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
