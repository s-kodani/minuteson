//! Versioned C ABI for shared capture decisions. Borrowed inputs are read only
//! for the duration of a call. No allocator ownership crosses this boundary.
// 各 extern 関数の前提（借用した入力は呼び出しの間だけ読まれる、所有は境界を越えない、
// ライフサイクルと prefix は1つのネイティブの制御・書き込みスレッドに属する）は、上のモジュール説明と
// 生成する C ヘッダー（include/mon_capture.h）の冒頭に書いてある。関数ごとの `# Safety` を足すと
// ABI ヘッダーの全関数の説明が変わり、ヘッダーを使う Swift 側のビルドの入力も変わるため、この crate だけ対象外にする。
#![allow(clippy::missing_safety_doc)]
use mon_core::capture::commit::RawPrefix;
use mon_core::capture::wav::{LiveMixer, RecordingInputError, RecordingInputIssue, WavPrefix};
use mon_core::capture::waveform::{WAVEFORM_BINS, WAVEFORM_BIN_MILLISECONDS, WAVEFORM_GAP};
use mon_core::capture::{limits, request, supervisor::InputLifecycle};
use mon_core::media::voice::VoiceConverter;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[no_mangle]
pub extern "C" fn mon_capture_pcm_geometry(rate: u32, channels: u32, frames: u64) -> bool {
    mon_core::capture::input::geometry(rate, channels, frames)
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_pcm_samples(values: *const f32, count: usize) -> bool {
    !values.is_null()
        && count > 0
        && count <= 96_000 * 8
        && mon_core::capture::input::samples(std::slice::from_raw_parts(values, count))
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_input_fault(
    value: *mut mon_core::capture::input::InputRetry,
    now: u64,
) {
    if let Some(value) = value.as_mut() {
        value.fault(now);
    }
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_input_valid(
    value: *mut mon_core::capture::input::InputRetry,
    now: u64,
) {
    if let Some(value) = value.as_mut() {
        value.valid(now);
    }
}

/// PCM and timestamps are borrowed during the callback. Returning false makes
/// the converter terminal; native IO failures must never drop audio silently.
pub type VoiceWrite =
    Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const i16, usize, i64, i64) -> bool>;

#[no_mangle]
pub extern "C" fn mon_voice_new(rate: u32, channels: u32) -> *mut VoiceConverter {
    catch_unwind(|| {
        VoiceConverter::new(rate, channels)
            .map(|v| Box::into_raw(Box::new(v)))
            .unwrap_or(std::ptr::null_mut())
    })
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn mon_voice_free(value: *mut VoiceConverter) {
    if !value.is_null() {
        drop(Box::from_raw(value));
    }
}
#[no_mangle]
pub unsafe extern "C" fn mon_voice_push(
    value: *mut VoiceConverter,
    samples: *const f32,
    count: usize,
    start_ns: i64,
    end_ns: i64,
    context: *mut std::ffi::c_void,
    write: VoiceWrite,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write)) = (value.as_mut(), write) else {
            return false;
        };
        if samples.is_null() || count == 0 || count > mon_core::media::voice::MAX_INPUT_FRAMES * 8 {
            return false;
        }
        let result = value.push(
            std::slice::from_raw_parts(samples, count),
            start_ns,
            end_ns,
            &mut |pcm, start, end| {
                if write(context, pcm.as_ptr(), pcm.len(), start, end) {
                    Ok(())
                } else {
                    Err("voice PCM sink failed")
                }
            },
        );
        if let Err(error) = result {
            eprintln!("mon_voice_push: {error}; start={start_ns}; end={end_ns}; samples={count}");
        }
        result.is_ok()
    }))
    .unwrap_or(false)
}
/// Feeds `frames` input frames of digital silence for capture time
/// `[start_ns, end_ns)` into the converter, keeping its filter state and clock
/// continuous across a capture gap or a verified silent stretch. Output that
/// only the silence determines is not passed to `write`; the caller records
/// that time as missing or quiet. `frames` is at most 16 s of the input rate
/// (`MonLimitMaxSilenceNanoseconds`).
#[no_mangle]
pub unsafe extern "C" fn mon_voice_push_silence(
    value: *mut VoiceConverter,
    frames: usize,
    start_ns: i64,
    end_ns: i64,
    context: *mut std::ffi::c_void,
    write: VoiceWrite,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write)) = (value.as_mut(), write) else {
            return false;
        };
        let result = value.push_silence(frames, start_ns, end_ns, &mut |pcm, start, end| {
            if write(context, pcm.as_ptr(), pcm.len(), start, end) {
                Ok(())
            } else {
                Err("voice PCM sink failed")
            }
        });
        if let Err(error) = result {
            eprintln!(
                "mon_voice_push_silence: {error}; start={start_ns}; end={end_ns}; frames={frames}"
            );
        }
        result.is_ok()
    }))
    .unwrap_or(false)
}
#[no_mangle]
pub unsafe extern "C" fn mon_voice_finish(
    value: *mut VoiceConverter,
    context: *mut std::ffi::c_void,
    write: VoiceWrite,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write)) = (value.as_mut(), write) else {
            return false;
        };
        value
            .finish(&mut |pcm, start, end| {
                if write(context, pcm.as_ptr(), pcm.len(), start, end) {
                    Ok(())
                } else {
                    Err("voice PCM sink failed")
                }
            })
            .is_ok()
    }))
    .unwrap_or(false)
}
#[no_mangle]
pub unsafe extern "C" fn mon_voice_caf_header(
    frames: u64,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if output.is_null() || capacity < 68 {
        return -1;
    }
    match mon_core::media::caf::voice_header(frames) {
        Ok(bytes) => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, 68);
            68
        }
        Err(_) => -1,
    }
}

/// Fixed-offset mono PCM16 WAV header, also used by native import/test writers.
#[no_mangle]
pub unsafe extern "C" fn mon_voice_wav_header(
    frames: u64,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if output.is_null() || capacity < mon_core::capture::wav::WAV_HEADER_BYTES {
        return -1;
    }
    match mon_core::capture::wav::header(frames) {
        Ok(bytes) => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            bytes.len() as isize
        }
        Err(_) => -1,
    }
}

/// Borrowed mixed PCM belongs to the DSP call. Copy it to the bounded native
/// save queue; returning false makes the mixer permanently failed.
pub type WavWrite =
    Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const i16, usize, u64, i64, u32) -> bool>;

pub type WavOmit = Option<unsafe extern "C" fn(*mut std::ffi::c_void, u64, i64, i64) -> bool>;
pub type WavSpace = Option<unsafe extern "C" fn(*mut std::ffi::c_void) -> isize>;

#[repr(C)]
pub struct MonWavIncoming {
    pub lane: u32,
    pub samples: usize,
    pub start_ns: i64,
    pub end_ns: i64,
}

#[no_mangle]
pub extern "C" fn mon_capture_pressure(
    reason: u32,
    lane: u32,
    start_ns: i64,
    end_ns: i64,
    frames: u64,
) {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static REPORTS: [[AtomicU64; 2]; 4] = [const { [const { AtomicU64::new(0) }; 2] }; 4];
    let Some(counter) = REPORTS
        .get(reason as usize)
        .and_then(|r| r.get(lane as usize))
    else {
        return;
    };
    let occurrence = counter.fetch_add(1, Ordering::Relaxed) + 1;
    if occurrence <= 16 || occurrence.is_power_of_two() {
        let reason = [
            "acquisition_queue",
            "storage_time",
            "storage_reservation",
            "mixer_capacity",
        ][reason as usize];
        let _ = writeln!(
            std::io::stderr().lock(),
            "mon_capture_pressure: reason={reason} lane={lane} startNs={start_ns} endNs={end_ns} frames={frames} occurrence={occurrence}"
        );
    }
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_drain_available(
    value: *mut LiveMixer,
    through_ns: i64,
    elapsed_ns: u64,
    incoming: MonWavIncoming,
    context: *mut std::ffi::c_void,
    space: WavSpace,
    write: WavWrite,
    omit: WavOmit,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(space), Some(write), Some(omit)) =
            (value.as_mut(), space, write, omit)
        else {
            return false;
        };
        value
            .drain_recording_available(
                through_ns,
                elapsed_ns,
                (incoming.samples != 0).then_some(mon_core::capture::wav::PendingRecordingInput {
                    lane: incoming.lane,
                    samples: incoming.samples,
                    start: incoming.start_ns,
                    end: incoming.end_ns,
                }),
                &mut || usize::try_from(space(context)).map_err(|_| "live WAV sink failed"),
                &mut |pcm, first, origin, coverage| {
                    write(context, pcm.as_ptr(), pcm.len(), first, origin, coverage)
                        .then_some(())
                        .ok_or("live WAV sink failed")
                },
                &mut |gap| publish_wav_omission(context, omit, gap),
                &mut |lane, start, end, frames| mon_capture_pressure(3, lane, start, end, frames),
            )
            .is_ok()
    }))
    .unwrap_or(false)
}

unsafe fn publish_wav_omission(
    context: *mut std::ffi::c_void,
    callback: unsafe extern "C" fn(*mut std::ffi::c_void, u64, i64, i64) -> bool,
    gap: mon_core::capture::wav::WavOmission,
) -> Result<(), &'static str> {
    use std::io::Write;
    let (frame, start, end) = (gap.frame, gap.start_nanoseconds, gap.end_nanoseconds);
    if !callback(context, frame, start, end) {
        return Err("live WAV gap sink failed");
    }
    let _ = writeln!(
        std::io::stderr().lock(),
        "mon_capture_wav_gap: reason=elapsed_budget frame={frame} startNs={start} endNs={end}"
    );
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_drain_recording(
    value: *mut LiveMixer,
    through_ns: i64,
    elapsed_ns: u64,
    context: *mut std::ffi::c_void,
    write: WavWrite,
    omit: WavOmit,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write), Some(omit)) = (value.as_mut(), write, omit) else {
            return false;
        };
        value
            .drain_recording(
                through_ns,
                elapsed_ns,
                &mut |pcm, first, origin, coverage| {
                    write(context, pcm.as_ptr(), pcm.len(), first, origin, coverage)
                        .then_some(())
                        .ok_or("live WAV sink failed")
                },
                &mut |gap| publish_wav_omission(context, omit, gap),
            )
            .is_ok()
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_finish_recording(
    value: *mut LiveMixer,
    elapsed_ns: u64,
    context: *mut std::ffi::c_void,
    write: WavWrite,
    omit: WavOmit,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write), Some(omit)) = (value.as_mut(), write, omit) else {
            return false;
        };
        value
            .finish_recording(
                elapsed_ns,
                &mut |pcm, first, origin, coverage| {
                    write(context, pcm.as_ptr(), pcm.len(), first, origin, coverage)
                        .then_some(())
                        .ok_or("live WAV sink failed")
                },
                &mut |gap| publish_wav_omission(context, omit, gap),
            )
            .is_ok()
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub extern "C" fn mon_wav_mixer_new() -> *mut LiveMixer {
    catch_unwind(|| Box::into_raw(Box::new(LiveMixer::new()))).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_free(value: *mut LiveMixer) {
    if !value.is_null() {
        drop(Box::from_raw(value));
    }
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_push(
    value: *mut LiveMixer,
    lane: u32,
    epoch: u64,
    sequence: u64,
    samples: *const i16,
    count: usize,
    start_ns: i64,
    end_ns: i64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(value) = value.as_mut() else { return false; };
        if samples.is_null() || count == 0 || count > mon_core::media::voice::MAX_OUTPUT_FRAMES {
            return false;
        }
        let result = value.push(lane, epoch, sequence, std::slice::from_raw_parts(samples, count), start_ns, end_ns);
        if let Err(error) = result { eprintln!("mon_wav_mixer_push: {error}; lane={lane}; sequence={sequence}; start={start_ns}; end={end_ns}"); }
        result.is_ok()
    })).unwrap_or(false)
}

#[derive(Clone, Copy)]
#[repr(C)]
pub enum MonWavInputCode {
    MonWavAccepted = 0,
    MonWavMixedFrontier = 1,
    MonWavLaneOverlap = 2,
    MonWavInvalidTime = 3,
    MonWavFutureTime = 4,
    MonWavClockRatio = 5,
    MonWavInvalidInput = 6,
    MonWavOrder = 7,
    MonWavCapacity = 8,
    MonWavUnavailable = 9,
    MonWavCapacityDropped = 10,
}

#[repr(C)]
pub struct MonWavInputResult {
    pub code: MonWavInputCode,
    pub discarded: usize,
    // -1 は受理したサンプルがないことを表す。
    pub kept_from_ns: i64,
    pub through_ns: i64,
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_push_recording(
    value: *mut LiveMixer,
    lane: u32,
    epoch: u64,
    sequence: u64,
    samples: *const i16,
    count: usize,
    start_ns: i64,
    end_ns: i64,
    observed_ns: i64,
) -> MonWavInputResult {
    use std::sync::atomic::{AtomicU64, Ordering};
    use MonWavInputCode::*;

    static REPORTS: [[AtomicU64; 5]; 2] = [const { [const { AtomicU64::new(0) }; 5] }; 2];
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let value = value.as_mut().ok_or(RecordingInputError::Unavailable)?;
        if samples.is_null() || count == 0 || count > mon_core::media::voice::MAX_OUTPUT_FRAMES {
            return Err(RecordingInputError::InvalidInput);
        }
        value.push_recording(
            lane,
            epoch,
            sequence,
            std::slice::from_raw_parts(samples, count),
            start_ns,
            end_ns,
            observed_ns,
        )
    }))
    .unwrap_or(Err(RecordingInputError::Unavailable));

    let (code, reason, discarded, kept_from_ns, through_ns) = match outcome {
        Ok(result) => {
            let (code, reason) = match result.issue {
                None => (MonWavAccepted, "accepted"),
                Some(RecordingInputIssue::MixedFrontier) => (MonWavMixedFrontier, "mixed_frontier"),
                Some(RecordingInputIssue::LaneOverlap) => (MonWavLaneOverlap, "lane_overlap"),
                Some(RecordingInputIssue::InvalidTime) => (MonWavInvalidTime, "invalid_time"),
                Some(RecordingInputIssue::FutureTime) => (MonWavFutureTime, "future_time"),
                Some(RecordingInputIssue::ClockRatio) => (MonWavClockRatio, "clock_ratio"),
                Some(RecordingInputIssue::CapacityDropped) => {
                    (MonWavCapacityDropped, "capacity_dropped")
                }
            };
            (
                code,
                reason,
                result.discarded,
                result.kept_from.unwrap_or(-1),
                result.through,
            )
        }
        Err(error) => {
            let (code, reason) = match error {
                RecordingInputError::InvalidInput => (MonWavInvalidInput, "invalid_input"),
                RecordingInputError::Order => (MonWavOrder, "input_order"),
                RecordingInputError::Capacity => (MonWavCapacity, "capacity"),
                RecordingInputError::Unavailable => (MonWavUnavailable, "mixer_unavailable"),
            };
            (code, reason, 0, -1, -1)
        }
    };
    let index = code as usize;
    if matches!(code, MonWavCapacityDropped) {
        mon_capture_pressure(3, lane, start_ns, end_ns, discarded as u64);
    } else if index != 0 {
        let occurrence = if index <= 5 {
            REPORTS[lane as usize][index - 1].fetch_add(1, Ordering::Relaxed) + 1
        } else {
            1
        };
        if occurrence <= 16 || occurrence.is_power_of_two() {
            let _ = std::io::Write::write_fmt(
                &mut std::io::stderr().lock(),
                format_args!("mon_capture_wav_input: reason={reason} lane={lane} epoch={epoch} sequence={sequence} startNs={start_ns} endNs={end_ns} observedNs={observed_ns} frames={count} discardedFrames={discarded} keptFromNs={kept_from_ns} throughNs={through_ns} occurrence={occurrence}\n"),
            );
        }
    }
    MonWavInputResult {
        code,
        discarded,
        kept_from_ns,
        through_ns,
    }
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_advance(
    value: *mut LiveMixer,
    lane: u32,
    sequence: u64,
    through_ns: i64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(value) = value.as_mut() else { return false; };
        let result = value.advance(lane, sequence, through_ns);
        if let Err(error) = result { eprintln!("mon_wav_mixer_advance: {error}; lane={lane}; sequence={sequence}; through={through_ns}"); }
        result.is_ok()
    })).unwrap_or(false)
}

/// `mon_wav_mixer_advance` に加え、`quiet` なら進めた範囲を再生のない区間として波形に残す。
/// PC 音声（lane 1）の取得が接続中で、待っている音声がないときだけ指定する。
#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_advance_quiet(
    value: *mut LiveMixer,
    lane: u32,
    sequence: u64,
    through_ns: i64,
    quiet: bool,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(value) = value.as_mut() else { return false; };
        let result = value.advance_with_quiet(lane, sequence, through_ns, quiet);
        if let Err(error) = result { eprintln!("mon_wav_mixer_advance_quiet: {error}; lane={lane}; sequence={sequence}; through={through_ns}; quiet={quiet}"); }
        result.is_ok()
    })).unwrap_or(false)
}

/// 無音と確かめた位置の直後に PC 音声（lane 1）が再開するとき、`mon_wav_mixer_push_recording`
/// の前に、無音をその開始まで延ばす。同じ取得が接続し続けていて受け付けなかった音声がないと
/// 確かめた場合だけ呼ぶ。`sequence` は lane 1 で直前に受け付けた番号。延ばしたら 1、延ばす
/// 条件を満たさなければ 0、順序が壊れていれば -1。
#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_extend_quiet(
    value: *mut LiveMixer,
    sequence: u64,
    samples: usize,
    start_ns: i64,
    end_ns: i64,
    observed_ns: i64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(value) = value.as_mut() else {
            return -1;
        };
        match value.extend_quiet(sequence, samples, start_ns, end_ns, observed_ns) {
            Ok(advanced) => i32::from(advanced),
            Err(error) => {
                eprintln!(
                    "mon_wav_mixer_extend_quiet: {error}; sequence={sequence}; start={start_ns}"
                );
                -1
            }
        }
    }))
    .unwrap_or(-1)
}

/// 受け付けた音声の確定済み波形区間。保存の進み具合には左右されない。1区間は 4000 フレーム（250ms）。
#[repr(C)]
pub struct MonWaveformSnapshot {
    /// 原点が確定していれば true
    pub available: bool,
    pub origin_ns: i64,
    /// `microphone[0]` と `system[0]` の区間番号
    pub first_bin: u64,
    /// 0..=120
    pub count: u32,
    /// 0..=1000, -2=gap
    pub microphone: [i16; 120],
    /// 0..=1000, -1=quiet, -2=gap
    pub system: [i16; 120],
    pub has_quiet: bool,
    /// 最新の無音範囲の終わり
    pub quiet_through_ns: i64,
}
const _: () = assert!(WAVEFORM_BINS == 120);

/// 波形区間を写し取る。合成処理を変更する呼び出しと同じスレッドかロックの中で呼ぶ。
/// 音声を受け付けて原点が決まるまでは `available` が false で区間を持たない。
#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_waveform(
    value: *const LiveMixer,
    out: *mut MonWaveformSnapshot,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(value) = value.as_ref() else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let snapshot = value.waveform();
        let count = snapshot.microphone.len();
        let mut result = MonWaveformSnapshot {
            available: snapshot.origin_ns.is_some(),
            origin_ns: snapshot.origin_ns.unwrap_or(0),
            first_bin: snapshot.first_bin,
            count: count as u32,
            microphone: [WAVEFORM_GAP; WAVEFORM_BINS],
            system: [WAVEFORM_GAP; WAVEFORM_BINS],
            has_quiet: snapshot.quiet_through_ns.is_some(),
            quiet_through_ns: snapshot.quiet_through_ns.unwrap_or(0),
        };
        result.microphone[..count].copy_from_slice(&snapshot.microphone);
        result.system[..count].copy_from_slice(&snapshot.system);
        out.write(result);
        true
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_drain(
    value: *mut LiveMixer,
    through_ns: i64,
    context: *mut std::ffi::c_void,
    write: WavWrite,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write)) = (value.as_mut(), write) else {
            return false;
        };
        value
            .drain(through_ns, &mut |pcm, first, origin, coverage| {
                if write(context, pcm.as_ptr(), pcm.len(), first, origin, coverage) {
                    Ok(())
                } else {
                    Err("live WAV sink failed")
                }
            })
            .is_ok()
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_mixer_finish(
    value: *mut LiveMixer,
    context: *mut std::ffi::c_void,
    write: WavWrite,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(value), Some(write)) = (value.as_mut(), write) else {
            return false;
        };
        value
            .finish(&mut |pcm, first, origin, coverage| {
                if write(context, pcm.as_ptr(), pcm.len(), first, origin, coverage) {
                    Ok(())
                } else {
                    Err("live WAV sink failed")
                }
            })
            .is_ok()
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub extern "C" fn mon_wav_prefix_empty() -> WavPrefix {
    WavPrefix::default()
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_prepare_commit(
    prefix: *const WavPrefix,
    receipt: *const u8,
    length: usize,
    next: *mut WavPrefix,
    tip: *mut u8,
    capacity: usize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(prefix), Some(next)) = (prefix.as_ref(), next.as_mut()) else {
            return -1;
        };
        let Some(receipt) = utf8(receipt, length, limits::MAX_ENTRY_BYTES as usize) else {
            return -1;
        };
        let Ok(plan) = prefix.prepare(receipt.as_bytes()) else {
            return -1;
        };
        if tip.is_null() || capacity < plan.tip.len() {
            return -1;
        }
        std::ptr::copy_nonoverlapping(plan.tip.as_ptr(), tip, plan.tip.len());
        *next = plan.next;
        plan.tip.len() as isize
    }))
    .unwrap_or(-1)
}

#[no_mangle]
pub unsafe extern "C" fn mon_wav_prefix_tip(
    prefix: *const WavPrefix,
    owner: *const u8,
    owner_len: usize,
    closed: bool,
    tip: *mut u8,
    capacity: usize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(prefix) = prefix.as_ref() else {
            return -1;
        };
        let Some(owner) = utf8(owner, owner_len, 36) else {
            return -1;
        };
        let Ok(bytes) = prefix.tip(owner, closed) else {
            return -1;
        };
        if tip.is_null() || capacity < bytes.len() {
            return -1;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), tip, bytes.len());
        bytes.len() as isize
    }))
    .unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn mon_capture_abi_version() -> u32 {
    1
}
/// `mon_capture_limit` で読む上限の名前。番号は変えない。
#[derive(Clone, Copy)]
#[repr(C)]
pub enum MonCaptureLimit {
    MonLimitMaxSegments = 1,
    MonLimitMaxEntryBytes = 2,
    MonLimitMaxMetadataBytes = 3,
    MonLimitTipReserveBytes = 4,
    MonLimitMaxClockMaps = 5,
    MonLimitMaxPendingBytes = 6,
    MonLimitMaxPendingNanoseconds = 7,
    MonLimitMaxPendingPackets = 8,
    MonLimitAcquisitionTimeoutNanoseconds = 9,
    MonLimitRetryNanoseconds = 10,
    MonLimitMaxStoragePendingBytes = 11,
    MonLimitMaxStoragePendingNanoseconds = 12,
    MonLimitMaxStoragePendingJobs = 13,
    MonLimitMaxSilenceNanoseconds = 14,
    MonLimitInputStallNanoseconds = 15,
    MonLimitMixLatencyNanoseconds = 16,
    MonLimitPlayingOverrideNanoseconds = 17,
    MonLimitPcmTimeoutNanoseconds = 18,
    MonLimitCheckpointFrames = 19,
    MonLimitMaxLevelLineBytes = 20,
    MonLimitQuietRangeNanoseconds = 21,
    MonLimitQuietMeasurementNanoseconds = 22,
    MonLimitWaveformBinMilliseconds = 23,
    MonLimitWaveformBins = 24,
}
#[no_mangle]
pub extern "C" fn mon_capture_limit(key: MonCaptureLimit) -> u64 {
    match key {
        MonCaptureLimit::MonLimitMaxSegments => u64::from(limits::MAX_SEGMENTS),
        MonCaptureLimit::MonLimitMaxEntryBytes => limits::MAX_ENTRY_BYTES,
        MonCaptureLimit::MonLimitMaxMetadataBytes => limits::MAX_METADATA_BYTES,
        MonCaptureLimit::MonLimitTipReserveBytes => limits::TIP_RESERVE_BYTES,
        MonCaptureLimit::MonLimitMaxClockMaps => limits::MAX_CLOCK_MAPS,
        MonCaptureLimit::MonLimitMaxPendingBytes => limits::MAX_PENDING_BYTES,
        MonCaptureLimit::MonLimitMaxPendingNanoseconds => limits::MAX_PENDING_NANOSECONDS,
        MonCaptureLimit::MonLimitMaxPendingPackets => u64::from(limits::MAX_PENDING_PACKETS),
        MonCaptureLimit::MonLimitAcquisitionTimeoutNanoseconds => {
            limits::ACQUISITION_TIMEOUT_NANOSECONDS
        }
        MonCaptureLimit::MonLimitRetryNanoseconds => limits::RETRY_NANOSECONDS,
        MonCaptureLimit::MonLimitMaxStoragePendingBytes => limits::MAX_STORAGE_PENDING_BYTES,
        MonCaptureLimit::MonLimitMaxStoragePendingNanoseconds => {
            limits::MAX_STORAGE_PENDING_NANOSECONDS
        }
        MonCaptureLimit::MonLimitMaxStoragePendingJobs => {
            u64::from(limits::MAX_STORAGE_PENDING_JOBS)
        }
        MonCaptureLimit::MonLimitMaxSilenceNanoseconds => limits::MAX_SILENCE_NANOSECONDS,
        MonCaptureLimit::MonLimitInputStallNanoseconds => limits::INPUT_STALL_NANOSECONDS,
        MonCaptureLimit::MonLimitMixLatencyNanoseconds => limits::MIX_LATENCY_NANOSECONDS,
        MonCaptureLimit::MonLimitPlayingOverrideNanoseconds => limits::PLAYING_OVERRIDE_NANOSECONDS,
        MonCaptureLimit::MonLimitPcmTimeoutNanoseconds => limits::PCM_TIMEOUT_NANOSECONDS,
        MonCaptureLimit::MonLimitCheckpointFrames => limits::CHECKPOINT_FRAMES,
        MonCaptureLimit::MonLimitMaxLevelLineBytes => limits::MAX_LEVEL_LINE_BYTES,
        MonCaptureLimit::MonLimitQuietRangeNanoseconds => limits::QUIET_RANGE_NANOSECONDS,
        MonCaptureLimit::MonLimitQuietMeasurementNanoseconds => {
            limits::QUIET_MEASUREMENT_NANOSECONDS
        }
        MonCaptureLimit::MonLimitWaveformBinMilliseconds => WAVEFORM_BIN_MILLISECONDS,
        MonCaptureLimit::MonLimitWaveformBins => WAVEFORM_BINS as u64,
    }
}
#[no_mangle]
pub extern "C" fn mon_capture_permits_commit(
    segments: u32,
    metadata: u64,
    maps: u64,
    next_bytes: u64,
    next_maps: u64,
) -> bool {
    limits::permits_commit(segments, metadata, maps, next_bytes, next_maps)
}
#[no_mangle]
pub extern "C" fn mon_capture_permits_pending(
    bytes: u64,
    nanoseconds: u64,
    packets: u32,
    next_bytes: u64,
    next_nanoseconds: u64,
) -> bool {
    limits::permits_pending(bytes, nanoseconds, packets, next_bytes, next_nanoseconds)
}
#[no_mangle]
pub extern "C" fn mon_capture_permits_storage_pending(
    bytes: u64,
    nanoseconds: u64,
    jobs: u32,
    next_bytes: u64,
    next_nanoseconds: u64,
) -> bool {
    limits::permits_storage_pending(bytes, nanoseconds, jobs, next_bytes, next_nanoseconds)
}
unsafe fn utf8<'a>(ptr: *const u8, len: usize, max: usize) -> Option<&'a str> {
    if ptr.is_null() || len > max {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok()
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_valid_owner(ptr: *const u8, len: usize) -> bool {
    utf8(ptr, len, 36).is_some_and(request::valid_owner)
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_valid_uid(ptr: *const u8, len: usize) -> bool {
    utf8(ptr, len, 1024).is_some_and(request::valid_uid)
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_valid_selection(
    ptr: *const u8,
    len: usize,
    owner: *const u8,
    owner_len: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(text) = utf8(ptr, len, 4096) else {
            return false;
        };
        let Some(owner) = utf8(owner, owner_len, 36) else {
            return false;
        };
        request::MicrophoneSelectionRequest::parse(text.as_bytes(), owner).is_ok()
    }))
    .unwrap_or(false)
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_lifecycle(state: *mut InputLifecycle, action: u32) -> i32 {
    let Some(state) = state.as_mut() else {
        return -1;
    };
    match action {
        1 => {
            if state.begin() {
                1
            } else {
                -1
            }
        }
        2 => {
            if state.connect() {
                1
            } else {
                -1
            }
        }
        3 | 4 => state.interrupt(action == 4).map(i32::from).unwrap_or(-1),
        5 => {
            state.stop();
            1
        }
        _ => -1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn mon_capture_catalog_order(
    ptr: *const u8,
    len: usize,
    output: *mut u32,
    capacity: usize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(text) = utf8(ptr, len, 512 * 1024) else {
            return -1;
        };
        let Ok(order) = mon_core::capture::catalog::order(text.as_bytes()) else {
            return -1;
        };
        if order.len() > capacity || (!order.is_empty() && output.is_null()) {
            return -1;
        }
        if !order.is_empty() {
            std::ptr::copy_nonoverlapping(order.as_ptr(), output, order.len());
        }
        order.len() as isize
    }))
    .unwrap_or(-1)
}

pub type ReadAt = Option<unsafe extern "C" fn(*mut std::ffi::c_void, u64, *mut u8, usize) -> isize>;
#[no_mangle]
pub unsafe extern "C" fn mon_media_validate_m4a(
    length: u64,
    context: *mut std::ffi::c_void,
    read: ReadAt,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(read) = read else {
            return false;
        };
        mon_core::media::m4a::validate(length, |offset, output| {
            if read(context, offset, output.as_mut_ptr(), output.len()) != output.len() as isize {
                return Err("M4A cannot be read");
            }
            Ok(())
        })
        .is_ok()
    }))
    .unwrap_or(false)
}

#[no_mangle]
pub unsafe extern "C" fn mon_capture_caf_header(
    rate: u32,
    channels: u32,
    frames: u64,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if output.is_null() || capacity < 68 {
        return -1;
    }
    match mon_core::media::caf::header(rate, channels, frames) {
        Ok(bytes) => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            68
        }
        Err(_) => -1,
    }
}

#[no_mangle]
pub extern "C" fn mon_capture_prefix_empty() -> RawPrefix {
    RawPrefix::default()
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_prefix_hash(
    prefix: *const RawPrefix,
    output: *mut u8,
    capacity: usize,
) -> bool {
    let Some(prefix) = prefix.as_ref() else {
        return false;
    };
    let Some(hash) = prefix.hash() else {
        return false;
    };
    if output.is_null() || capacity < 64 {
        return false;
    }
    std::ptr::copy_nonoverlapping(hash.as_ptr(), output, 64);
    true
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_prepare_commit(
    prefix: *const RawPrefix,
    receipt: *const u8,
    length: usize,
    next: *mut RawPrefix,
    tip: *mut u8,
    capacity: usize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(prefix), Some(next)) = (prefix.as_ref(), next.as_mut()) else {
            return -1;
        };
        let Some(receipt) = utf8(receipt, length, limits::MAX_ENTRY_BYTES as usize) else {
            return -1;
        };
        let Ok(plan) = prefix.prepare(receipt.as_bytes()) else {
            return -1;
        };
        if tip.is_null() || capacity < plan.tip.len() {
            return -1;
        }
        std::ptr::copy_nonoverlapping(plan.tip.as_ptr(), tip, plan.tip.len());
        *next = plan.next;
        plan.tip.len() as isize
    }))
    .unwrap_or(-1)
}
#[no_mangle]
pub unsafe extern "C" fn mon_capture_prefix_tip(
    prefix: *const RawPrefix,
    owner: *const u8,
    owner_len: usize,
    lane: *const u8,
    lane_len: usize,
    closed: bool,
    tip: *mut u8,
    capacity: usize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(prefix) = prefix.as_ref() else {
            return -1;
        };
        let (Some(owner), Some(lane)) = (utf8(owner, owner_len, 36), utf8(lane, lane_len, 10))
        else {
            return -1;
        };
        let Ok(bytes) = prefix.tip(owner, lane, closed) else {
            return -1;
        };
        if tip.is_null() || capacity < bytes.len() {
            return -1;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), tip, bytes.len());
        bytes.len() as isize
    }))
    .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn collect(
        context: *mut std::ffi::c_void,
        pcm: *const i16,
        count: usize,
        _start: i64,
        _end: i64,
    ) -> bool {
        (*(context as *mut Vec<i16>)).extend_from_slice(std::slice::from_raw_parts(pcm, count));
        true
    }

    // 名前を付ける前の番号と値。録音ヘルパーは同じ値で動き続ける。
    #[test]
    fn every_named_limit_keeps_its_number_and_value() {
        use MonCaptureLimit::*;
        let limits = [
            (MonLimitMaxSegments, 32_768),
            (MonLimitMaxEntryBytes, 65 * 1024),
            (MonLimitMaxMetadataBytes, 32 * 1024 * 1024),
            (MonLimitTipReserveBytes, 1024),
            (MonLimitMaxClockMaps, 65_536),
            (MonLimitMaxPendingBytes, 16 * 1024 * 1024),
            (MonLimitMaxPendingNanoseconds, 20_000_000_000),
            (MonLimitMaxPendingPackets, 4096),
            (MonLimitAcquisitionTimeoutNanoseconds, 5_000_000_000),
            (MonLimitRetryNanoseconds, 1_000_000_000),
            (MonLimitMaxStoragePendingBytes, 16 * 1024 * 1024),
            (MonLimitMaxStoragePendingNanoseconds, 120_000_000_000),
            (MonLimitMaxStoragePendingJobs, 4096),
            (MonLimitMaxSilenceNanoseconds, 16_000_000_000),
            (MonLimitInputStallNanoseconds, 750_000_000),
            (MonLimitMixLatencyNanoseconds, 250_000_000),
            (MonLimitPlayingOverrideNanoseconds, 5_000_000_000),
            (MonLimitPcmTimeoutNanoseconds, 3_000_000_000),
            (MonLimitCheckpointFrames, 64_000),
            (MonLimitMaxLevelLineBytes, 16 * 1024),
            (MonLimitQuietRangeNanoseconds, 1_000_000_000),
            (MonLimitQuietMeasurementNanoseconds, 500_000_000),
            (MonLimitWaveformBinMilliseconds, 250),
            (MonLimitWaveformBins, 120),
        ];
        for (index, (key, value)) in limits.into_iter().enumerate() {
            assert_eq!(key as usize, index + 1);
            assert_eq!(mon_capture_limit(key), value, "{}", index + 1);
        }
    }

    #[test]
    fn push_silence_continues_the_converter_through_the_c_abi() {
        unsafe {
            let converter = mon_voice_new(48_000, 1);
            let mut written = Vec::<i16>::new();
            let context = &mut written as *mut Vec<i16> as *mut std::ffi::c_void;
            let signal = [0.25f32; 4800];
            assert!(mon_voice_push(
                converter,
                signal.as_ptr(),
                signal.len(),
                0,
                100_000_000,
                context,
                Some(collect)
            ));
            assert!(mon_voice_push_silence(
                converter,
                48_000,
                100_000_000,
                1_100_000_000,
                context,
                Some(collect)
            ));
            assert!(mon_voice_push(
                converter,
                signal.as_ptr(),
                signal.len(),
                1_100_000_000,
                1_200_000_000,
                context,
                Some(collect)
            ));
            assert!(mon_voice_finish(converter, context, Some(collect)));
            // The second of silence is not written. Only outputs centred on a real
            // input frame are: exactly the 1600 samples (16 kHz) of each 100 ms burst,
            // with no filter tail reaching into the silence on either side.
            assert_eq!(written.len(), 3200);
            assert!(!mon_voice_push_silence(
                converter,
                0,
                0,
                1,
                context,
                Some(collect)
            ));
            mon_voice_free(converter);
        }
    }
}
