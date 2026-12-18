//! Live evidence of verified, durably advertised recording segments. Final
//! recording completion still requires producer closure and WAV publication.
use crate::recording_segments::{live::LivePrefix, Lane};
use serde::Serialize;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const SAFE: u64 = 9_007_199_254_740_991;
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Track {
    state: &'static str,
    frames: Option<u64>,
    age_ms: Option<u64>,
}
impl Track {
    fn unknown(state: &'static str) -> Self {
        Self {
            state,
            frames: None,
            age_ms: None,
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    schema_version: u8,
    owner_id: String,
    revision: u64,
    pub(crate) microphone: Track,
    pub(crate) system: Track,
}
fn milliseconds(duration: std::time::Duration) -> Result<u64, String> {
    u64::try_from(duration.as_millis().saturating_add(1))
        .ok()
        .filter(|v| *v <= SAFE)
        .ok_or_else(|| "書込み確認の時刻が範囲外です".into())
}
#[derive(Default)]
struct TrackReader {
    prefix: LivePrefix,
    previous: Option<(u64, u64, Instant)>,
}
impl TrackReader {
    fn read(&mut self, directory: &File, owner: &str, lane: Lane) -> Track {
        let result = (|| {
            let Some((frames, modified)) = self.prefix.read(directory, owner, lane)? else {
                return Ok(Track::unknown("waiting"));
            };
            let mut age = milliseconds(
                SystemTime::now()
                    .duration_since(modified)
                    .map_err(|_| "書込み確認の時計が逆行しました")?,
            )?;
            if let Some((old_frames, old_age, read_at)) = &self.previous {
                if frames == *old_frames {
                    age = age.max(old_age.saturating_add(milliseconds(read_at.elapsed())?));
                }
            }
            self.previous = Some((frames, age, Instant::now()));
            Ok(Track {
                state: "written",
                frames: Some(frames),
                age_ms: Some(age),
            })
        })();
        result.unwrap_or_else(|_: String| Track::unknown("unavailable"))
    }
}
/// What the last verification of a recording's saved audio found. A snapshot is
/// built from it at any time: ages count from when each input's newest
/// checkpoint was written, so they keep growing between verifications.
#[derive(Clone, Debug)]
pub(crate) enum Observed {
    /// The single WAV checks out: per input, verified frames and the write time
    /// of its newest checkpoint.
    Shared([(u64, Option<SystemTime>); 2]),
    /// A published checkpoint did not match its audio, or could not be read.
    Unavailable,
    /// There is no single WAV (yet): each input's own files are read when asked.
    PerLane,
}
fn shared_track((frames, modified): (u64, Option<SystemTime>)) -> Track {
    if frames == 0 {
        return Track::unknown("waiting");
    }
    let age = modified
        .and_then(|at| SystemTime::now().duration_since(at).ok())
        .and_then(|d| milliseconds(d).ok());
    match age {
        Some(age) => Track {
            state: "written",
            frames: Some(frames),
            age_ms: Some(age),
        },
        None => Track::unknown("unavailable"),
    }
}
pub(crate) struct WriteReader {
    directory: File,
    owner: Option<String>,
    revision: Arc<AtomicU64>,
    microphone: TrackReader,
    system: TrackReader,
    wav: crate::storage::recordings::wav::Cursor,
}
impl WriteReader {
    pub(crate) fn pin(directory: &Path) -> Result<Self, String> {
        Ok(Self {
            directory: crate::input_levels::open_capture_directory(directory)?,
            owner: None,
            revision: Arc::new(AtomicU64::new(0)),
            microphone: Default::default(),
            system: Default::default(),
            wav: Default::default(),
        })
    }
    /// The cache of this reader's verifications. Both count revisions in one
    /// sequence, so a client never sees a revision go back when it moves from
    /// one to the other.
    pub(crate) fn cache(&self) -> Arc<WriteCache> {
        Arc::new(WriteCache {
            observed: Mutex::default(),
            revision: self.revision.clone(),
            maintained: AtomicBool::new(false),
        })
    }
    fn next_revision(&self) -> Result<u64, String> {
        next_revision(&self.revision)
    }
    /// Checks every advertised checkpoint not yet checked against its audio
    /// (SHA-256) and reports what holds. Reads files; call it when something new
    /// was published, not on a timer of its own.
    pub(crate) fn verify(&mut self, directory: &Path, owner: &str) -> Result<Observed, String> {
        if !crate::input_levels::valid_owner(owner)
            || self.owner.as_ref().is_some_and(|v| v != owner)
            || directory.canonicalize().map_err(|e| e.to_string())? != directory
        {
            return Err("書込み確認する録音の対象が変更されました".into());
        }
        self.check_directory(directory)?;
        self.owner = Some(owner.into());
        let observed = match self.wav.read(directory, owner, &|| false) {
            Ok(Some(_)) => Observed::Shared(std::array::from_fn(|index| {
                (self.wav.coverage[index], self.wav.coverage_modified[index])
            })),
            Ok(None) => Observed::PerLane,
            Err(_) => Observed::Unavailable,
        };
        self.check_directory(directory)?;
        Ok(observed)
    }
    /// Verifies now and builds the snapshot, reading each input's own files for
    /// a recording that is not a single WAV. This is the whole check, run on
    /// every request, for recordings that do not announce their checkpoints.
    pub(crate) fn read(&mut self, directory: &Path, owner: &str) -> Result<Snapshot, String> {
        let observed = self.verify(directory, owner)?;
        let revision = self.next_revision()?;
        let (microphone, system) = match observed {
            Observed::Shared(lanes) => (shared_track(lanes[0]), shared_track(lanes[1])),
            Observed::Unavailable => (Track::unknown("unavailable"), Track::unknown("unavailable")),
            Observed::PerLane => (
                self.microphone
                    .read(&self.directory, owner, Lane::Microphone),
                self.system.read(&self.directory, owner, Lane::System),
            ),
        };
        let result = Snapshot {
            schema_version: 1,
            owner_id: owner.into(),
            revision,
            microphone,
            system,
        };
        self.check_directory(directory)?;
        Ok(result)
    }
    fn check_directory(&self, path: &Path) -> Result<(), String> {
        let held = crate::native_fs::metadata(&self.directory).map_err(|e| e.to_string())?;
        let current =
            crate::native_fs::metadata(&crate::input_levels::open_capture_directory(path)?)
                .map_err(|e| e.to_string())?;
        #[cfg(any(unix, windows))]
        {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            if held.dev() != current.dev()
                || held.ino() != current.ino()
                || held.created().map_err(|e| e.to_string())?
                    != current.created().map_err(|e| e.to_string())?
            {
                return Err("書込み確認先の実体が変更されました".into());
            }
        }
        Ok(())
    }
}
fn next_revision(counter: &AtomicU64) -> Result<u64, String> {
    let revision = counter.fetch_add(1, Ordering::AcqRel) + 1;
    if revision >= SAFE {
        return Err("書込み確認する録音の対象が変更されました".into());
    }
    Ok(revision)
}
/// The newest verification, shared by every window that asks about this
/// recording. Asking never opens a file; the verifier thread does that when the
/// helper announces a new checkpoint.
pub(crate) struct WriteCache {
    observed: Mutex<Option<Result<Observed, String>>>,
    revision: Arc<AtomicU64>,
    maintained: AtomicBool,
}
impl WriteCache {
    /// True while a verifier keeps this cache current.
    pub(crate) fn maintained(&self) -> bool {
        self.maintained.load(Ordering::Acquire)
    }
    fn store(&self, result: Result<Observed, String>) {
        *self.observed.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    }
    /// The snapshot of the last verification, aged to now. Before the first
    /// verification finishes nothing is written yet, as far as anyone can tell.
    pub(crate) fn snapshot(&self, owner: &str) -> Result<Snapshot, String> {
        let observed = self
            .observed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (microphone, system) = match observed {
            None | Some(Ok(Observed::PerLane)) => {
                (Track::unknown("waiting"), Track::unknown("waiting"))
            }
            Some(Ok(Observed::Shared(lanes))) => (shared_track(lanes[0]), shared_track(lanes[1])),
            Some(Ok(Observed::Unavailable)) => {
                (Track::unknown("unavailable"), Track::unknown("unavailable"))
            }
            Some(Err(error)) => return Err(error),
        };
        Ok(Snapshot {
            schema_version: 1,
            owner_id: owner.into(),
            revision: next_revision(&self.revision)?,
            microphone,
            system,
        })
    }
}
/// With no new checkpoint the verifier still looks once this often, as a safety
/// net against a missed announcement.
pub(crate) const SAFETY_NET: Duration = Duration::from_secs(10);
/// Verifies the recording's saved audio when its helper announces a new
/// checkpoint (and once at the start, and every `SAFETY_NET` without news), and
/// keeps the cache current. It ends when the feed closes: the helper exited, or
/// the recording was released. It holds only the reader and the cache, never the
/// capture or child locks, so hashing cannot delay a stop.
pub(crate) fn spawn_verifier(
    levels: Arc<crate::input_levels::LevelFeed>,
    reader: Arc<Mutex<WriteReader>>,
    cache: Arc<WriteCache>,
    directory: PathBuf,
    owner: String,
    safety_net: Duration,
) -> std::io::Result<()> {
    use crate::input_levels::CheckpointWait;
    std::thread::Builder::new()
        .name("recording-write-verifier".into())
        .spawn(move || {
            cache.maintained.store(true, Ordering::Release);
            let mut seen = None;
            loop {
                match levels.wait_checkpoints(seen, safety_net) {
                    CheckpointWait::Closed => break,
                    // Remember the count before verifying: one announced
                    // meanwhile wakes the next wait at once.
                    CheckpointWait::Advanced(count) => seen = Some(count),
                    CheckpointWait::Idle if levels.checkpoints().is_none() => continue,
                    CheckpointWait::Idle => {}
                }
                let result = reader
                    .lock()
                    .map_err(|_| "書込み確認のロックを取得できません".to_string())
                    .and_then(|mut reader| reader.verify(&directory, &owner));
                cache.store(result);
            }
            cache.maintained.store(false, Ordering::Release);
        })
        .map(|_| ())
}
#[cfg(test)]
mod tests;
