//! Minimal dynamically loaded C ABI from the pinned NeMo-Speech.cpp 0.3.1
//! headers `nemo_speech/diar.h` and `asr.h`. Runs only in this child process.
use super::{progress, wave, Request, Segment, MAX_SEGMENTS};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;

const VERSION: &str = "nemo-speech-asr 0.3.1";
const PRESET: &CStr = c"v3-offline";
// Audio handed over per call. The result does not depend on it; progress is
// reported after each call.
const PIECE_FRAMES: usize = 10 * wave::RATE as usize;

#[cfg(unix)]
unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}
#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// Never unloaded: the GPU backends keep global state until the process ends.
#[derive(Clone, Copy)]
struct Library(*mut c_void);
impl Library {
    fn open(path: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // Dependencies come from this DLL's directory and System32 only.
            let pointer =
                unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0x100 | 0x800) };
            if pointer.is_null() {
                return Err(format!(
                    "could not load the diarization library: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self(pointer))
        }
        #[cfg(unix)]
        {
            let path = CString::new(path.to_str().ok_or("invalid library path")?)
                .map_err(|e| e.to_string())?;
            // Darwin RTLD_NOW | RTLD_LOCAL.
            let pointer = unsafe { dlopen(path.as_ptr(), 2 | 4) };
            if pointer.is_null() {
                let reason = unsafe { dlerror() };
                return Err(format!(
                    "could not load the diarization library: {}",
                    text(reason)
                ));
            }
            Ok(Self(pointer))
        }
    }
    fn symbol(self, name: &str) -> Result<*mut c_void, String> {
        let c_name = CString::new(name).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let symbol = unsafe { dlsym(self.0, c_name.as_ptr()) };
        #[cfg(windows)]
        let symbol = unsafe { GetProcAddress(self.0, c_name.as_ptr()) };
        if symbol.is_null() {
            Err(format!("the diarization library has no {name}"))
        } else {
            Ok(symbol)
        }
    }
}

fn text(pointer: *const c_char) -> String {
    if pointer.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    }
}

/// `nemo_speech_diar_model_config`.
#[repr(C)]
struct ModelConfig {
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

/// `nemo_speech_diar_segment`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawSegment {
    start_time: f64,
    end_time: f64,
    speaker: i32,
}

type Model = *mut c_void;
type Stream = *mut c_void;

struct Api {
    last_error: unsafe extern "C" fn() -> *const c_char,
    create: unsafe extern "C" fn(*const ModelConfig, *mut Model) -> i32,
    destroy: unsafe extern "C" fn(Model),
    seconds_per_frame: unsafe extern "C" fn(Model) -> f64,
    open: unsafe extern "C" fn(Model, *mut Stream) -> i32,
    push: unsafe extern "C" fn(Stream, *const f32, usize, i32) -> i32,
    finish: unsafe extern "C" fn(Stream) -> i32,
    close: unsafe extern "C" fn(Stream),
    frame_count: unsafe extern "C" fn(Stream) -> i64,
    // The second argument is the segmentation config; NULL selects the same
    // library defaults that the command line uses.
    segments:
        unsafe extern "C" fn(Stream, *const c_void, *mut RawSegment, usize, *mut usize) -> i32,
}
impl Api {
    fn load(library: Library) -> Result<Self, String> {
        // Each transmute has an explicit signature copied from the public C
        // declarations.
        let version: unsafe extern "C" fn() -> *const c_char =
            unsafe { std::mem::transmute(library.symbol("nemo_speech_asr_version")?) };
        if text(unsafe { version() }) != VERSION {
            return Err("unsupported diarization library version".into());
        }
        Ok(unsafe {
            Self {
                last_error: std::mem::transmute(library.symbol("nemo_speech_asr_last_error")?),
                create: std::mem::transmute(library.symbol("nemo_speech_diar_create")?),
                destroy: std::mem::transmute(library.symbol("nemo_speech_diar_destroy")?),
                seconds_per_frame: std::mem::transmute(
                    library.symbol("nemo_speech_diar_seconds_per_frame")?,
                ),
                open: std::mem::transmute(library.symbol("nemo_speech_diar_stream_open")?),
                push: std::mem::transmute(library.symbol("nemo_speech_diar_stream_push_f32")?),
                finish: std::mem::transmute(library.symbol("nemo_speech_diar_stream_finish")?),
                close: std::mem::transmute(library.symbol("nemo_speech_diar_stream_close")?),
                frame_count: std::mem::transmute(library.symbol("nemo_speech_diar_frame_count")?),
                segments: std::mem::transmute(library.symbol("nemo_speech_diar_segments")?),
            }
        })
    }
    fn check(&self, status: i32, step: &str) -> Result<(), String> {
        if status == 0 {
            Ok(())
        } else {
            Err(format!(
                "{step} failed with status {status}: {}",
                text(unsafe { (self.last_error)() })
            ))
        }
    }
}

struct OwnedModel<'a>(&'a Api, Model);
impl Drop for OwnedModel<'_> {
    fn drop(&mut self) {
        unsafe { (self.0.destroy)(self.1) }
    }
}
struct OwnedStream<'a>(&'a OwnedModel<'a>, Stream);
impl Drop for OwnedStream<'_> {
    fn drop(&mut self) {
        unsafe { (self.0 .0.close)(self.1) }
    }
}

pub(super) fn diarize(
    request: &Request,
    mut audio: wave::Audio,
    report: &mut dyn FnMut(u32),
) -> Result<Vec<Segment>, String> {
    let api = Api::load(Library::open(&request.library)?)?;
    // The library takes UTF-8 on every platform.
    let path = CString::new(request.model.to_str().ok_or("invalid model path")?)
        .map_err(|e| e.to_string())?;
    let config = ModelConfig {
        size: std::mem::size_of::<ModelConfig>(),
        model_path: path.as_ptr(),
        gpu: if request.gpu { 0 } else { -1 },
        preset: PRESET.as_ptr(),
        // "Keep the preset value" is 0 for these, but -1 for the left context,
        // where 0 is an explicit setting that changes the result.
        chunk_frames: 0,
        right_context_frames: 0,
        left_context_frames: -1,
        fifo_frames: 0,
        spkcache_frames: 0,
        update_period_frames: 0,
    };
    let mut pointer = std::ptr::null_mut();
    api.check(unsafe { (api.create)(&config, &mut pointer) }, "model load")?;
    if pointer.is_null() {
        return Err("model load returned no model".into());
    }
    let model = OwnedModel(&api, pointer);
    let frame_seconds = unsafe { (api.seconds_per_frame)(model.1) };
    if !(frame_seconds.is_finite() && frame_seconds > 0.0) {
        return Err("invalid frame duration".into());
    }
    let mut pointer = std::ptr::null_mut();
    api.check(unsafe { (api.open)(model.1, &mut pointer) }, "stream open")?;
    if pointer.is_null() {
        return Err("stream open returned no stream".into());
    }
    let stream = OwnedStream(&model, pointer);
    let total = audio.seconds();
    while let Some(samples) = audio.read(PIECE_FRAMES)? {
        api.check(
            unsafe { (api.push)(stream.1, samples.as_ptr(), samples.len(), wave::RATE as i32) },
            "audio processing",
        )?;
        let labeled = unsafe { (api.frame_count)(stream.1) };
        report(progress(labeled as f64 * frame_seconds, total));
    }
    api.check(unsafe { (api.finish)(stream.1) }, "final processing")?;
    report(10_000);

    let mut count = 0;
    let none = std::ptr::null();
    api.check(
        unsafe { (api.segments)(stream.1, none, std::ptr::null_mut(), 0, &mut count) },
        "segment count",
    )?;
    if count > MAX_SEGMENTS {
        return Err("too many segments".into());
    }
    let mut raw = vec![RawSegment::default(); count];
    if count > 0 {
        let capacity = raw.len();
        api.check(
            unsafe { (api.segments)(stream.1, none, raw.as_mut_ptr(), capacity, &mut count) },
            "segment read",
        )?;
        if count > capacity {
            return Err("segment count changed".into());
        }
        raw.truncate(count);
    }
    Ok(raw
        .into_iter()
        .map(|s| Segment {
            start: s.start_time,
            end: s.end_time,
            speaker: s.speaker,
        })
        .collect())
}
