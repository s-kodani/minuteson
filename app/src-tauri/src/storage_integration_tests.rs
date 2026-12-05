//! Integration coverage that requires the application's actual controllers.

#[cfg(unix)]
pub(crate) mod real_admission;

#[cfg(all(test, unix))]
mod desktop_hooks;
#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(all(test, unix))]
mod retained;

#[cfg(unix)]
pub(crate) mod markdown_generation;

#[cfg(unix)]
pub(crate) mod diarization;

#[cfg(unix)]
mod analysis_flow;

#[cfg(unix)]
mod post_analysis;
