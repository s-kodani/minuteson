//! Headless speaker diarization over one complete WAV with the NeMo-Speech.cpp
//! C API. No capture, network or DB. The parent verifies the helper, library,
//! model and WAV fingerprints, owns and reaps this process, and enforces its
//! time limit. Standard output is RTTM; standard error carries
//! `progress 12.50%` records and diagnostics.
#[cfg(any(target_os = "macos", windows))]
mod native;
mod wave;

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;

pub const PROTOCOL: &str = "1";
pub const MAX_SEGMENTS: usize = 100_000;

pub struct Request {
    pub library: PathBuf,
    pub model: PathBuf,
    pub wave: PathBuf,
    pub gpu: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    /// 1-based, as the library numbers speakers.
    pub speaker: i32,
}

fn request(args: &[OsString]) -> Result<Request, String> {
    if args.len() != 10 {
        return Err("five named argument pairs are required".into());
    }
    let mut fields = std::collections::BTreeMap::new();
    for pair in args.chunks_exact(2) {
        let name = pair[0].to_str().ok_or("invalid argument name")?;
        if fields.insert(name, &pair[1]).is_some() {
            return Err("duplicate argument".into());
        }
    }
    let mut take = |name| fields.remove(name).ok_or_else(|| format!("missing {name}"));
    if take("--protocol-version")?.to_str() != Some(PROTOCOL) {
        return Err("unsupported protocol".into());
    }
    let library = PathBuf::from(take("--library")?);
    let model = PathBuf::from(take("--model")?);
    let wave = PathBuf::from(take("--wave")?);
    let gpu = match take("--device")?.to_str() {
        Some("gpu") => true,
        Some("cpu") => false,
        _ => return Err("device must be gpu or cpu".into()),
    };
    if !fields.is_empty() || [&library, &model, &wave].iter().any(|p| !p.is_absolute()) {
        return Err("invalid arguments or relative paths".into());
    }
    Ok(Request {
        library,
        model,
        wave,
        gpu,
    })
}

/// The same lines as `nemo-speech diarize --format rttm --recording-id mon`.
fn rttm(segments: &[Segment]) -> Result<String, String> {
    let mut out = String::new();
    for segment in segments {
        let Segment {
            start,
            end,
            speaker,
        } = *segment;
        if !(start.is_finite() && end.is_finite() && start >= 0.0 && end > start && speaker >= 1) {
            return Err("invalid native segment".into());
        }
        writeln!(
            out,
            "SPEAKER mon 1 {start:.3} {:.3} <NA> <NA> speaker_{speaker} <NA> <NA>",
            end - start
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Hundredths of a percent of the audio that has been labeled.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn progress(labeled_seconds: f64, audio_seconds: f64) -> u32 {
    let done = labeled_seconds / audio_seconds;
    if done.is_finite() {
        (done.clamp(0.0, 1.0) * 10_000.0) as u32
    } else {
        0
    }
}

fn execute(args: &[OsString]) -> Result<String, String> {
    let request = request(args)?;
    let audio = wave::Audio::open(&request.wave)?;
    #[cfg(any(target_os = "macos", windows))]
    {
        let mut reported = 0;
        let segments = native::diarize(&request, audio, &mut |value| {
            if value > reported {
                reported = value;
                // Missing progress never changes the result.
                let _ = writeln!(
                    std::io::stderr(),
                    "progress {}.{:02}%",
                    value / 100,
                    value % 100
                );
            }
        })?;
        rttm(&segments)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (audio, &request.library, &request.model, request.gpu);
        Err("this helper supports macOS and Windows only".into())
    }
}

fn main() {
    let result = execute(&std::env::args_os().skip(1).collect::<Vec<_>>()).and_then(|output| {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(output.as_bytes())
            .and_then(|()| stdout.flush())
            .map_err(|e| e.to_string())
    });
    if let Err(error) = result {
        eprintln!("speaker diarization failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;
