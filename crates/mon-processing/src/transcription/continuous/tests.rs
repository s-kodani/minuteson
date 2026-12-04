use super::*;

#[test]
fn execution_events_are_bound_to_the_active_attempt() {
    let attempt = Attempt::new(
        Mode::WhisperWholeInput,
        NonZeroU64::new(16_000).unwrap(),
        NonZeroU64::new(4096).unwrap(),
    );
    let mut resumed = Attempt::new(
        Mode::WhisperWholeInput,
        NonZeroU64::new(16_000).unwrap(),
        NonZeroU64::new(4096).unwrap(),
    );
    let result = || Event::Finished {
        consumed_input_frames: 16_000,
        output_bytes: 42,
    };
    assert_eq!(
        resumed.validate(attempt.id, Event::Progress(Progress::Preparing)),
        Err(InvalidEvent::StaleAttempt)
    );
    assert_eq!(
        resumed.validate(attempt.id, result()),
        Err(InvalidEvent::StaleAttempt)
    );
    assert_eq!(
        resumed.validate(resumed.id, Event::Cancelled),
        Err(InvalidEvent::UnexpectedCancellationState)
    );
    assert_eq!(resumed.validate(resumed.id, result()), Ok(()));
    resumed.request_cancel();
    assert_eq!(
        resumed.validate(resumed.id, result()),
        Err(InvalidEvent::UnexpectedCancellationState)
    );
    assert_eq!(resumed.validate(resumed.id, Event::Cancelled), Ok(()));
}

#[test]
fn progress_and_output_require_supported_units_and_complete_bounded_data() {
    let attempt = Attempt::new(
        Mode::ReazonSpeechContinuousVad,
        NonZeroU64::new(16_000).unwrap(),
        NonZeroU64::new(4096).unwrap(),
    );
    for progress in [
        Progress::InputFrames(16_001),
        Progress::WhisperDecodePercent(50),
        Progress::ReazonSpeechVad {
            consumed_input_frames: 16_001,
            finalized_utterances: 1,
        },
    ] {
        assert_eq!(
            attempt.validate(attempt.id, Event::Progress(progress)),
            Err(InvalidEvent::InvalidProgress)
        );
    }
    assert_eq!(
        attempt.validate(attempt.id, Event::Progress(Progress::InputFrames(16_000))),
        Ok(())
    );
    let whisper = Attempt::new(
        Mode::WhisperWholeInput,
        NonZeroU64::new(16_000).unwrap(),
        NonZeroU64::new(4096).unwrap(),
    );
    let reazon = || {
        Event::Progress(Progress::ReazonSpeechVad {
            consumed_input_frames: 16_000,
            finalized_utterances: 1,
        })
    };
    assert_eq!(attempt.validate(attempt.id, reazon()), Ok(()));
    assert_eq!(
        whisper.validate(whisper.id, reazon()),
        Err(InvalidEvent::InvalidProgress)
    );
    for (consumed_input_frames, output_bytes) in
        [(15_999, 42), (16_001, 42), (16_000, 0), (16_000, 4097)]
    {
        assert_eq!(
            attempt.validate(
                attempt.id,
                Event::Finished {
                    consumed_input_frames,
                    output_bytes
                }
            ),
            Err(InvalidEvent::InvalidOutput)
        );
    }
    assert_eq!(
        attempt.validate(
            attempt.id,
            Event::Finished {
                consumed_input_frames: 16_000,
                output_bytes: 4096
            }
        ),
        Ok(())
    );
}
