//! Integration coverage that requires the application's actual controllers.

mod meeting_access;
#[cfg(target_os = "macos")]
mod swift_capture;
#[cfg(target_os = "windows")]
mod windows_parity;
