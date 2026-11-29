//! Local ASR execution through registered adapters. No shell, network, speaker inference or text
//! substitutions are involved. The scheduler owns input/output provenance.
pub(crate) mod asr;
pub(crate) mod commands;
// 全体入力と連続VADのランナーを導入した時点で使用する。
#[allow(dead_code)]
mod continuous;
mod guard;
mod recovery;
pub(crate) mod transducer;
pub(crate) use recovery::ReviewRange;
pub(crate) mod input;
pub(crate) mod vad;
#[cfg(test)]
pub(crate) mod wave;
pub(crate) mod whisper;
mod windows_acceleration;
mod windowed_v4;

use windowed_v4::SavedRecognition;
#[cfg(test)]
use windowed_v4::collect_ignored_hotwords;
#[cfg(test)]
pub(crate) use windowed_v4::{enqueue, process, RetryRequest, StartRequest};
pub(crate) use windowed_v4::{enqueue_with_stamp, RecognitionPolicy, Runner};
pub(crate) use mon_contracts::ProcessingError;

#[cfg(test)]
pub(crate) fn reference_is_repetitive(segments: &[whisper::Segment]) -> bool {
    !guard::reasons(segments, None).is_empty()
}
