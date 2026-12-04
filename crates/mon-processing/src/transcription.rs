//! Local ASR execution through registered adapters.
pub mod asr;
pub mod continuous;
mod guard;
pub mod input;
mod reazon_continuous;
mod recovery;
mod transducer;
pub mod vad;
pub mod wave;
pub mod whisper;
pub mod whisper_whole;
mod whisper_whole_job;
mod windowed_v4;
mod windows_acceleration;

use crate::job_context::JobContext;
#[cfg(any(test, feature = "test-support"))]
use crate::storage::{JobSnapshot, Storage};
use mon_contracts::ProcessingError;
use recovery::ReviewRange;
#[cfg(any(test, feature = "test-support"))]
pub use whisper_whole_job::with_forced_v4;
#[cfg(any(test, feature = "test-support"))]
pub use windowed_v4::{enqueue, RetryRequest, StartRequest};
pub use windowed_v4::{enqueue_cancellable, RecognitionPolicy};

#[cfg(any(test, feature = "test-support"))]
pub fn process(
    storage: &Storage,
    job_id: &str,
    stopping: &impl Fn() -> bool,
    progress: &impl Fn(JobSnapshot),
) -> Result<Option<String>, ProcessingError> {
    run(&JobContext::for_test(storage, job_id, stopping, progress)?)
}

pub fn run(context: &JobContext<'_>) -> Result<Option<String>, ProcessingError> {
    use crate::current_formats::{continuous_transcription, ContinuousMode};

    let (spec, checkpoint) = context.fixed_input()?;
    match continuous_transcription(&spec.parameters) {
        Some(ContinuousMode::WhisperWholeInput) => {
            whisper_whole_job::run(context, spec).map_err(Into::into)
        }
        Some(ContinuousMode::ReazonSpeechContinuousVad) => {
            if checkpoint.is_some_and(|data| data != serde_json::json!({"restart":true})) {
                return Err("連続 VAD の再試行情報が不正です".into());
            }
            reazon_continuous::run(context, spec).map_err(Into::into)
        }
        None => windowed_v4::run(context, spec, checkpoint),
    }
}
