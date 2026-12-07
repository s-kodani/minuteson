use super::publication_files::Directory;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const LEDGER: &str = "capture-generations.json";
pub(super) const SOURCES: &str = "capture-generations";
const MAX_GENERATIONS: u32 = 8192;
const MAX_LEDGER_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Ledger {
    schema_version: u32,
    owner_id: String,
    pub(super) generations: Vec<Generation>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Generation {
    pub(super) number: u32,
    pub(super) ended: Option<End>,
    pub(super) started_ns: Option<u64>,
    pub(super) ended_ns: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum End {
    Exited,
    Stopped,
    LaunchFailed,
}

impl Generation {
    pub(super) fn leaf(&self) -> String {
        format!("generation-{:08}", self.number)
    }

    pub(super) fn lease_leaf(&self) -> String {
        format!("{}.lease", self.leaf())
    }

    pub(super) fn validate_origin(&self, origin: u64, end: u64) -> bool {
        self.started_ns
            .is_some_and(|start| origin >= start.saturating_sub(1_000_000_000))
            && self
                .ended_ns
                .is_none_or(|stop| end <= stop.saturating_add(1_000_000_000))
    }
}

impl Ledger {
    fn decode(bytes: &[u8], owner: &str) -> Result<Self, String> {
        let ledger: Self = serde_json::from_value(crate::capture_manifest::decode_unique(bytes)?)
            .map_err(|error| error.to_string())?;
        if ledger.schema_version != 1
            || ledger.owner_id != owner
            || !crate::input_levels::valid_owner(owner)
            || ledger.generations.len() > MAX_GENERATIONS as usize
            || ledger.generations.iter().enumerate().any(|(index, entry)| {
                entry.number as usize != index + 1
                    || (entry.ended.is_none() && index + 1 != ledger.generations.len())
            })
        {
            return Err("録音世代の記録が不正です".into());
        }
        Ok(ledger)
    }

    pub(super) fn read(base: &Directory, owner: &str) -> Result<Option<Self>, String> {
        base.read_json_with_limit(LEDGER, MAX_LEDGER_BYTES)?
            .map(|(bytes, _)| Self::decode(&bytes, owner))
            .transpose()
    }

    fn change<T>(
        base: &Path,
        owner: &str,
        update: impl FnOnce(&mut Self, &Directory) -> Result<T, String>,
    ) -> Result<T, String> {
        let base = Directory::open(base)?;
        let prior = base.read_json_with_limit(LEDGER, MAX_LEDGER_BYTES)?;
        let mut ledger = if let Some((bytes, _)) = &prior {
            Self::decode(bytes, owner)?
        } else {
            if !crate::input_levels::valid_owner(owner) {
                return Err("録音世代の所有者が不正です".into());
            }
            Self {
                schema_version: 1,
                owner_id: owner.into(),
                generations: Vec::new(),
            }
        };
        let result = update(&mut ledger, &base)?;
        base.json_with_limit(
            LEDGER,
            &ledger,
            prior.as_ref().map(|(_, stamp)| stamp),
            MAX_LEDGER_BYTES,
        )?;
        Ok(result)
    }
}

pub fn allocate(base: &Path, owner: &str) -> Result<PathBuf, String> {
    let (path, generation) = Ledger::change(base, owner, |ledger, base| {
        let number = ledger.generations.len() as u32 + 1;
        if number > MAX_GENERATIONS || ledger.generations.last().is_some_and(|g| g.ended.is_none())
        {
            return Err("次の録音世代を用意できません".into());
        }
        if number == 1 && !base.path.join(SOURCES).exists() {
            base.create_child(SOURCES)?;
        }
        let generation = Generation {
            number,
            ended: None,
            started_ns: monotonic_ns(),
            ended_ns: None,
        };
        ledger.generations.push(generation.clone());
        Ok((base.path.join(SOURCES), generation))
    })?;
    let sources = Directory::open(&path)?;
    let lease = sources.create(&generation.lease_leaf())?;
    crate::native_fs::sync_handle(&lease).map_err(|error| error.to_string())?;
    Ok(sources.create_child(&generation.leaf())?.path)
}

/// Pin the start and the end of every generation to `ns`. A synthetic recording writes
/// its audio at fixed times, but the ledger stamps each generation with the real clock; a
/// slow runner that takes over a second between two generations would put the audio
/// outside the one-second window of `validate_origin` and change what the test probes.
#[cfg(any(test, feature = "test-support"))]
pub fn pin_times(base: &Path, owner: &str, ns: u64) -> Result<(), String> {
    Ledger::change(base, owner, |ledger, _| {
        for generation in &mut ledger.generations {
            generation.started_ns = Some(ns);
            generation.ended_ns = generation.ended_ns.map(|_| ns);
        }
        Ok(())
    })
}

pub fn finish(base: &Path, owner: &str, stopped: bool, launched: bool) -> Result<(), String> {
    Ledger::change(base, owner, |ledger, _| {
        let generation = ledger
            .generations
            .last_mut()
            .ok_or("録音世代がありません")?;
        if generation.ended.is_none() {
            generation.ended_ns = monotonic_ns();
            generation.ended = Some(if stopped {
                End::Stopped
            } else if launched {
                End::Exited
            } else {
                End::LaunchFailed
            });
        }
        Ok(())
    })
}

#[cfg(windows)]
fn monotonic_ns() -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(value: *mut i64) -> i32;
        fn QueryPerformanceFrequency(value: *mut i64) -> i32;
    }
    let (mut ticks, mut frequency) = (0, 0);
    if unsafe {
        QueryPerformanceCounter(&mut ticks) == 0 || QueryPerformanceFrequency(&mut frequency) == 0
    } || ticks < 0
        || frequency <= 0
    {
        return None;
    }
    u64::try_from(ticks as u128 * 1_000_000_000 / frequency as u128).ok()
}

#[cfg(target_os = "macos")]
// libc の mach_timebase_info は mach2 クレートへの移行を促す非推奨。依存を足さず、この呼び出しの範囲だけ許す。
#[allow(deprecated)]
fn monotonic_ns() -> Option<u64> {
    unsafe extern "C" {
        fn mach_continuous_time() -> u64;
    }
    let mut timebase = libc::mach_timebase_info { numer: 0, denom: 0 };
    if unsafe { libc::mach_timebase_info(&mut timebase) } != 0 || timebase.denom == 0 {
        return None;
    }
    u64::try_from(
        u128::from(unsafe { mach_continuous_time() }) * u128::from(timebase.numer)
            / u128::from(timebase.denom),
    )
    .ok()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn monotonic_ns() -> Option<u64> {
    None
}

pub fn retry_delay(failure: usize) -> Duration {
    Duration::from_secs(match failure {
        0 => 0,
        1..=4 => 1 << (failure - 1),
        _ => 30,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_schedule_switches_to_periodic_recovery() {
        assert_eq!(
            (0..8)
                .map(|attempt| retry_delay(attempt).as_secs())
                .collect::<Vec<_>>(),
            [0, 1, 2, 4, 8, 30, 30, 30]
        );
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn closed_generation_is_required_for_next_intent() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let owner = uuid::Uuid::new_v4().to_string();
        let first = allocate(&root, &owner).unwrap();
        assert!(first.read_dir().unwrap().next().is_none());
        assert!(allocate(&root, &owner).is_err());
        finish(&root, &owner, false, true).unwrap();
        let second = allocate(&root, &owner).unwrap();
        let parent = Directory::open(&root).unwrap();
        let ledger = Ledger::read(&parent, &owner).unwrap().unwrap();
        assert_eq!(ledger.generations.len(), 2);
        assert!(matches!(ledger.generations[0].ended, Some(End::Exited)));
        assert!(ledger.generations[1].ended.is_none());
        assert_ne!(first, second);
        assert!(Ledger::read(&parent, &uuid::Uuid::new_v4().to_string()).is_err());
    }
}
