//! Worker protocol constraints recorded with a whole-input request.
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

pub const MAX_INFERENCE_SECONDS: u64 = 4 * 3600;
pub const MAX_FRAMES: u64 = 2 * 3600 * 16_000;
pub const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
pub const MAX_PROBE_FRAMES: u64 = 60 * 16_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Backend {
    Cpu,
    Metal,
    Vulkan,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Device {
    Metal {
        registry_id: String,
        os_build: String,
    },
    Vulkan {
        vendor_id: u32,
        device_id: u32,
        driver_id: u32,
        driver_version: u32,
        device_uuid: String,
        driver_uuid: String,
    },
}

impl Device {
    pub fn matches(&self, backend: Backend) -> bool {
        let uuid = |value: &str| {
            value.len() == 32
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && value.bytes().any(|b| b != b'0')
        };
        match self {
            Self::Metal {
                registry_id,
                os_build,
            } => {
                backend == Backend::Metal
                    && registry_id
                        .parse::<u64>()
                        .is_ok_and(|n| n > 0 && n.to_string() == *registry_id)
                    && (1..=63).contains(&os_build.len())
                    && os_build.bytes().all(|b| b.is_ascii_alphanumeric())
            }
            Self::Vulkan {
                vendor_id,
                driver_id,
                driver_version,
                device_uuid,
                driver_uuid,
                ..
            } => {
                backend == Backend::Vulkan
                    && *vendor_id != 0
                    && *driver_id != 0
                    && *driver_version != 0
                    && uuid(device_uuid)
                    && uuid(driver_uuid)
            }
        }
    }
}

const PREDICTION_LIMIT_MILLIS: u64 = 45 * 60 * 1000;
const MIN_DEADLINE_SECONDS: u64 = 180;
const DEADLINE_MARGIN: u64 = 3;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preparation {
    pub device: Device,
    pub probe_frames: NonZeroU64,
    pub inference_millis: NonZeroU64,
}

pub fn deadline(preparation: &Preparation, frames: NonZeroU64) -> Option<u64> {
    if preparation.probe_frames > frames || preparation.probe_frames.get() > MAX_PROBE_FRAMES {
        return None;
    }
    let estimated = preparation
        .inference_millis
        .get()
        .checked_mul(frames.get())?
        .div_ceil(preparation.probe_frames.get());
    if estimated > PREDICTION_LIMIT_MILLIS {
        return None;
    }
    let deadline = estimated
        .checked_mul(DEADLINE_MARGIN)?
        .div_ceil(1000)
        .max(MIN_DEADLINE_SECONDS);
    (deadline <= MAX_INFERENCE_SECONDS).then_some(deadline)
}
