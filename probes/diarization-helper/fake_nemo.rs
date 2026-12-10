//! A stand-in for the NeMo-Speech.cpp library. It rejects any argument that
//! differs from what the helper is meant to pass. Built only by check.sh.
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicPtr, Ordering};

#[repr(C)]
pub struct ModelConfig {
    size: usize,
    model_path: *const c_char,
    gpu: i32,
    preset: *const c_char,
    chunk_frames: i32,
    right_context_frames: i32,
    left_context_frames: i32,
    fifo_frames: i32,
    spkcache_frames: i32,
    update_period_frames: i32,
}
#[repr(C)]
pub struct Segment {
    start_time: f64,
    end_time: f64,
    speaker: i32,
}

struct Stream {
    samples: usize,
    finished: bool,
}

static ERROR: AtomicPtr<c_char> = AtomicPtr::new(std::ptr::null_mut());

fn fail(message: &'static CStr, status: i32) -> i32 {
    ERROR.store(message.as_ptr().cast_mut(), Ordering::SeqCst);
    status
}

#[no_mangle]
pub extern "C" fn nemo_speech_asr_version() -> *const c_char {
    c"nemo-speech-asr 0.3.1".as_ptr()
}
#[no_mangle]
pub extern "C" fn nemo_speech_asr_last_error() -> *const c_char {
    ERROR.load(Ordering::SeqCst)
}
/// # Safety
/// `config` and `out` follow the C declaration.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_create(
    config: *const ModelConfig,
    out: *mut *mut c_void,
) -> i32 {
    let config = &*config;
    if config.size != std::mem::size_of::<ModelConfig>()
        || CStr::from_ptr(config.preset) != c"v3-offline"
        || [
            config.chunk_frames,
            config.right_context_frames,
            config.fifo_frames,
            config.spkcache_frames,
            config.update_period_frames,
        ] != [0; 5]
        || config.left_context_frames != -1
        || ![0, -1].contains(&config.gpu)
    {
        return fail(c"unexpected model config", 1);
    }
    let Ok(path) = CStr::from_ptr(config.model_path).to_str() else {
        return fail(c"model path is not UTF-8", 1);
    };
    if path.ends_with("no-gpu.gguf") && config.gpu == 0 {
        return fail(c"no matching GPU device found", 3);
    }
    if !path.ends_with("モデル-é.gguf") || !std::path::Path::new(path).is_file() {
        return fail(c"unexpected model path", 1);
    }
    *out = Box::into_raw(Box::new(0_u8)).cast();
    0
}
/// # Safety
/// `model` came from `nemo_speech_diar_create`.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_destroy(model: *mut c_void) {
    drop(Box::from_raw(model.cast::<u8>()));
}
#[no_mangle]
pub extern "C" fn nemo_speech_diar_seconds_per_frame(_model: *const c_void) -> f64 {
    0.01
}
/// # Safety
/// `out` follows the C declaration.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_stream_open(
    _model: *mut c_void,
    out: *mut *mut c_void,
) -> i32 {
    let stream = Stream {
        samples: 0,
        finished: false,
    };
    *out = Box::into_raw(Box::new(stream)).cast();
    0
}
/// # Safety
/// `stream` is open and `samples` holds `count` values.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_stream_push_f32(
    stream: *mut c_void,
    samples: *const f32,
    count: usize,
    rate: i32,
) -> i32 {
    let samples = std::slice::from_raw_parts(samples, count);
    if rate != 16_000 || count > 160_000 || samples.iter().any(|s| *s != 0.0) {
        return fail(c"unexpected audio", 1);
    }
    (*stream.cast::<Stream>()).samples += count;
    0
}
/// # Safety
/// `stream` is open.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_stream_finish(stream: *mut c_void) -> i32 {
    (*stream.cast::<Stream>()).finished = true;
    0
}
/// # Safety
/// `stream` came from `nemo_speech_diar_stream_open`.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_stream_close(stream: *mut c_void) {
    drop(Box::from_raw(stream.cast::<Stream>()));
}
/// # Safety
/// `stream` is open.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_frame_count(stream: *const c_void) -> i64 {
    // 10 ms frames; the real model labels audio in whole chunks.
    ((*stream.cast::<Stream>()).samples / 160) as i64
}
/// # Safety
/// Follows the two-call C declaration.
#[no_mangle]
pub unsafe extern "C" fn nemo_speech_diar_segments(
    stream: *const c_void,
    config: *const c_void,
    out: *mut Segment,
    capacity: usize,
    count: *mut usize,
) -> i32 {
    let stream = &*stream.cast::<Stream>();
    if !config.is_null() || !stream.finished || stream.samples != 25 * 16_000 {
        return fail(c"unexpected segment request", 1);
    }
    *count = 2;
    if out.is_null() {
        return 0;
    }
    if capacity < 2 {
        return fail(c"segment buffer too small", 1);
    }
    out.write(Segment {
        start_time: 0.0,
        end_time: 1.5,
        speaker: 1,
    });
    out.add(1).write(Segment {
        start_time: 2.0,
        end_time: 2.5,
        speaker: 2,
    });
    0
}
