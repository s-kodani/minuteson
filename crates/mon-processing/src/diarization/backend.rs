//! Chooses the engine adapter that a fixed configuration names.
use super::nemo;
use super::sherpa::{self, Segment, SherpaConfig, SpeakerMerge};
use mon_models::engine::diarization::NEMO_SPEECH;
use std::path::Path;
use std::time::Duration;

/// A finished meeting run. `execution` is recorded by backends that can run on
/// different devices.
pub struct Completed {
    pub segments: Vec<Segment>,
    pub execution: Option<nemo::Provenance>,
}

enum Adapter {
    Sherpa,
    Nemo,
}
fn adapter(config: &SherpaConfig) -> Result<Adapter, String> {
    match config.backend.as_deref() {
        None => Ok(Adapter::Sherpa),
        Some(NEMO_SPEECH) => Ok(Adapter::Nemo),
        Some(_) => Err("未対応の話者分離バックエンドです".into()),
    }
}

pub fn parse_with_merges(
    bytes: &[u8],
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    duration_us: i64,
) -> Result<(Vec<Segment>, Vec<SpeakerMerge>), String> {
    match adapter(config)? {
        Adapter::Sherpa => sherpa::parse_with_merges(bytes, config, num_speakers, duration_us),
        // The model decides the speakers itself, so nothing is merged here.
        Adapter::Nemo => nemo::parse_output(bytes, config, num_speakers, duration_us)
            .map(|segments| (segments, vec![])),
    }
}

/// Rewrite an engine output made under `runtime` paths to the saved `logical`
/// conditions.
pub fn logical_output(
    bytes: &[u8],
    runtime: &SherpaConfig,
    logical: &SherpaConfig,
    num_speakers: Option<u32>,
    duration_us: i64,
) -> Result<Vec<u8>, String> {
    match adapter(logical)? {
        Adapter::Sherpa => {
            sherpa::logical_output(bytes, runtime, logical, num_speakers, duration_us)
        }
        // RTTM names no host path.
        Adapter::Nemo => {
            nemo::parse_output(bytes, logical, num_speakers, duration_us)?;
            Ok(bytes.to_vec())
        }
    }
}

/// Run a meeting job. `Ok(None)` is a cancellation.
pub fn run_meeting(
    config: &SherpaConfig,
    num_speakers: Option<u32>,
    directory: &Path,
    duration_us: i64,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(u32),
) -> Result<Option<Completed>, String> {
    match adapter(config)? {
        Adapter::Sherpa => Ok(sherpa::run_track_observed(
            config,
            num_speakers,
            directory,
            duration_us,
            Duration::from_secs(24 * 3600),
            cancelled,
            progress,
        )?
        .map(|segments| Completed {
            segments,
            execution: None,
        })),
        Adapter::Nemo => {
            config.validate_settings(num_speakers)?;
            progress(0);
            Ok(nemo::run_track(
                config,
                &nemo::helper_path()?,
                directory,
                duration_us,
                nemo::Plan::for_audio(duration_us),
                cancelled,
                progress,
            )?
            .map(|(segments, execution)| Completed {
                segments,
                execution: Some(execution),
            }))
        }
    }
}

/// The installation check of a model package, over a complete WAV on the CPU.
pub fn run_installation_check(
    config: &SherpaConfig,
    directory: &Path,
    duration_us: i64,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Vec<Segment>>, String> {
    match adapter(config)? {
        Adapter::Sherpa => sherpa::run_track_observed(
            config,
            None,
            directory,
            duration_us,
            timeout,
            cancelled,
            &|_| {},
        ),
        Adapter::Nemo => Ok(nemo::run_track(
            config,
            &nemo::helper_path()?,
            directory,
            duration_us,
            nemo::Plan::cpu_only(timeout),
            cancelled,
            &|_| {},
        )?
        .map(|(segments, _)| segments)),
    }
}
