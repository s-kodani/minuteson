//! Read-only live telemetry. Neither connection nor telemetry proves saved audio.
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

const LIMIT: u64 = 16 * 1024;
const SAFE: u64 = 9_007_199_254_740_991;
const SCHEMA: u32 = 2;
const BIN_MS: u32 = 250;
const BINS: usize = 120;
const PEAK: i16 = 1000;
const QUIET: i16 = -1;

#[cfg(unix)]
pub fn open_capture_directory(directory: &Path) -> Result<File, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Component;
    if !directory.is_absolute() {
        return Err("入力確認先は絶対パスが必要です".into());
    }
    let mut parent = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")
        .map_err(|e| e.to_string())?;
    for component in directory.components() {
        let Component::Normal(name) = component else {
            if component == Component::RootDir {
                continue;
            }
            return Err("入力確認先に不正なパス要素があります".into());
        };
        let name = std::ffi::CString::new(name.as_bytes()).map_err(|e| e.to_string())?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        parent = unsafe { File::from_raw_fd(fd) };
    }
    Ok(parent)
}
#[cfg(unix)]
pub fn open_capture_file_at(parent: &File, name: &str) -> Result<File, String> {
    open_capture_file_at_optional(parent, name)?
        .ok_or_else(|| "録音確認のファイルがありません".into())
}
#[cfg(unix)]
pub fn open_capture_file_at_optional(parent: &File, name: &str) -> Result<Option<File>, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    if !matches!(
        name,
        "input-levels.json"
            | "input-status.json"
            | "input-journal-status.json"
            | "microphone-selection.status.json"
            | "input-events.json"
            | "input-notices.json"
            | "manifest.json"
            | "microphone.caf"
            | "system.caf"
            | "microphone.wav"
            | "system.wav"
    ) {
        return Err("録音確認のファイル名が不正です".into());
    }
    let name = std::ffi::CString::new(name).unwrap();
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        return if error.kind() == std::io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(error.to_string())
        };
    }
    Ok(Some(unsafe { File::from_raw_fd(fd) }))
}
#[cfg(not(unix))]
pub fn open_capture_directory(directory: &Path) -> Result<File, String> {
    crate::windows_files::directory(directory)
}
#[cfg(not(unix))]
pub fn open_capture_file_at(parent: &File, name: &str) -> Result<File, String> {
    open_capture_file_at_optional(parent, name)?.ok_or("録音確認のファイルがありません".into())
}
#[cfg(not(unix))]
pub fn open_capture_file_at_optional(parent: &File, name: &str) -> Result<Option<File>, String> {
    if !matches!(
        name,
        "input-levels.json"
            | "input-status.json"
            | "input-journal-status.json"
            | "microphone-selection.status.json"
            | "input-events.json"
            | "input-notices.json"
            | "manifest.json"
            | "microphone.caf"
            | "system.caf"
            | "microphone.wav"
            | "system.wav"
    ) {
        return Err("録音確認のファイル名が不正です".into());
    }
    let path = crate::windows_files::path(parent)?.join(name);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
        Ok(_) => crate::windows_files::read(&path, true).map(Some),
    }
}
fn open_capture_file(directory: &Path, name: &str) -> Result<File, String> {
    open_capture_file_at(&open_capture_directory(directory)?, name)
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Track {
    state: String,
    window_frames: Option<u32>,
    age_ms: Option<u64>,
    rms: Option<f64>,
    peak: Option<f64>,
}
/// Finalized recorder bins of one input, oldest first: `None` is a gap, -1 is
/// PC audio without playback, otherwise the peak amplitude times 1000.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WaveformLane {
    first_bin: u64,
    bins: Vec<Option<i16>>,
}
impl WaveformLane {
    fn valid(&self, lowest: i16) -> bool {
        self.bins.len() <= BINS
            && self.first_bin <= SAFE - self.bins.len() as u64
            && self
                .bins
                .iter()
                .flatten()
                .all(|bin| (lowest..=PEAK).contains(bin))
    }
    /// The bin index just past the last finalized bin.
    fn end(&self) -> u64 {
        self.first_bin + self.bins.len() as u64
    }
    /// A finalized end never goes back and a finalized bin never changes.
    fn follows(&self, earlier: &Self) -> bool {
        self.end() >= earlier.end()
            && (self.first_bin.max(earlier.first_bin)..earlier.end()).all(|bin| {
                self.bins[(bin - self.first_bin) as usize]
                    == earlier.bins[(bin - earlier.first_bin) as usize]
            })
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Waveform {
    bin_ms: u32,
    // May trail the finalized end: the mixer accepts audio ahead of this clock.
    elapsed_ms: u64,
    microphone: WaveformLane,
    system: WaveformLane,
}
impl Waveform {
    fn valid(&self) -> bool {
        self.bin_ms == BIN_MS
            && self.elapsed_ms <= SAFE
            && self.microphone.valid(0)
            && self.system.valid(QUIET)
            && self.microphone.end() == self.system.end()
    }
    fn follows(&self, earlier: &Self) -> bool {
        self.microphone.follows(&earlier.microphone) && self.system.follows(&earlier.system)
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Publication {
    schema_version: u32,
    owner_id: String,
    revision: u64,
    microphone: Track,
    system: Track,
    waveform: Option<Waveform>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputLevels {
    schema_version: u32,
    owner_id: String,
    revision: u64,
    report_age_ms: u64,
    microphone: Track,
    system: Track,
    waveform: Option<Waveform>,
}

pub fn valid_owner(owner: &str) -> bool {
    uuid::Uuid::parse_str(owner).is_ok_and(|id| {
        id.get_version_num() == 4
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == owner
    })
}
fn parse(bytes: &[u8], owner: &str) -> Result<Publication, String> {
    if bytes.is_empty() || bytes.len() as u64 > LIMIT || !valid_owner(owner) {
        return Err("入力レベルの応答または対象が不正です".into());
    }
    let fields: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    for name in ["microphone", "system"] {
        let keys = ["state", "windowFrames", "ageMs", "rms", "peak"];
        let track = fields[name]
            .as_object()
            .ok_or("入力レベルの形式が不正です")?;
        if track.len() != keys.len() || keys.iter().any(|key| !track.contains_key(*key)) {
            return Err("入力レベルに必須項目がありません".into());
        }
    }
    // serde alone would read a missing waveform as null, and arrays as structs.
    let waveform = fields
        .get("waveform")
        .ok_or("入力レベルに必須項目がありません")?;
    if !waveform.is_null()
        && ["microphone", "system"]
            .iter()
            .any(|name| !waveform[name].is_object())
    {
        return Err("入力レベルの波形の形式が不正です".into());
    }
    let report: Publication = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if report.schema_version != SCHEMA
        || report.owner_id != owner
        || !(1..=SAFE).contains(&report.revision)
    {
        return Err("入力レベルの対象または版が一致しません".into());
    }
    for (track, system) in [(&report.microphone, false), (&report.system, true)] {
        let empty = track.window_frames.is_none()
            && track.age_ms.is_none()
            && track.rms.is_none()
            && track.peak.is_none();
        let valid = match track.state.as_str() {
            "waiting" | "unavailable" => empty,
            // PC audio that is connected but has nothing playing.
            "quiet" => system && empty,
            "measured" => {
                matches!(track.window_frames, Some(1..=1_000_000))
                    && track.age_ms.is_some_and(|v| v <= SAFE)
                    && matches!((track.rms, track.peak), (Some(rms), Some(peak))
                        if rms.is_finite() && peak.is_finite() && rms >= 0.0
                        && peak >= rms && peak <= 16.0)
            }
            _ => false,
        };
        if !valid {
            return Err("入力レベルの測定値が不正です".into());
        }
    }
    if report.waveform.as_ref().is_some_and(|w| !w.valid()) {
        return Err("入力レベルの波形が不正です".into());
    }
    Ok(report)
}

#[derive(Default)]
pub struct LevelReader {
    previous: Option<(Publication, u64, Instant)>,
    // The last accepted waveform, kept across publications that carry none.
    waveform: Option<Waveform>,
}
impl LevelReader {
    pub fn read(&mut self, directory: &Path, owner: &str) -> Result<InputLevels, String> {
        // directory is the exact canonical output pinned during child admission.
        if directory.canonicalize().map_err(|e| e.to_string())? != directory {
            return Err("録音の入力確認先が変更されました".into());
        }
        // Traverse through directory descriptors, not path-following opens: a
        // parent swapped to a symlink between checks cannot redirect this read.
        let file = open_capture_file(directory, "input-levels.json")?;
        self.read_file(file, owner)
    }
    // A private capture test already owns a pinned directory descriptor. Use
    // its descriptor-relative open instead of resolving that path a second time.
    pub fn read_file(&mut self, file: File, owner: &str) -> Result<InputLevels, String> {
        let metadata = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() > LIMIT {
            return Err("入力レベルのファイル形式または容量が不正です".into());
        }
        let modified = metadata.modified().map_err(|e| e.to_string())?;
        let started = Instant::now();
        let age = SystemTime::now()
            .duration_since(modified)
            .map_err(|_| "入力レベルの記録時刻が逆行しました")?;
        let mut bytes = Vec::new();
        (&file)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let after = crate::native_fs::metadata(&file).map_err(|e| e.to_string())?;
        if metadata.len() != after.len()
            || modified != after.modified().map_err(|e| e.to_string())?
        {
            return Err("入力レベルが読込み中に変更されました".into());
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 || metadata.dev() != after.dev() || metadata.ino() != after.ino() {
            return Err("入力レベルの実体が不正です".into());
        }
        let publication = parse(&bytes, owner)?;
        let millis = |duration: std::time::Duration| -> Result<u64, String> {
            u64::try_from(duration.as_millis().saturating_add(1))
                .ok()
                .filter(|v| *v <= SAFE)
                .ok_or_else(|| "入力レベルの時刻が範囲外です".into())
        };
        let mut report_age_ms = millis(age)?.saturating_add(millis(started.elapsed())?);
        if let Some((previous, first_age, first_read)) = &self.previous {
            if publication.owner_id != previous.owner_id || publication.revision < previous.revision
            {
                return Err("入力レベルの対象または版が逆行しました".into());
            }
            if publication.revision == previous.revision {
                if &publication != previous {
                    return Err("同じ入力レベルの版に異なる測定値があります".into());
                }
                report_age_ms =
                    report_age_ms.max(first_age.saturating_add(millis(first_read.elapsed())?));
            } else {
                if let (Some(next), Some(earlier)) = (&publication.waveform, &self.waveform) {
                    if !next.follows(earlier) {
                        return Err("入力レベルの確定した波形が変更または逆行しました".into());
                    }
                }
                self.previous = Some((publication.clone(), report_age_ms, Instant::now()));
            }
        } else {
            self.previous = Some((publication.clone(), report_age_ms, Instant::now()));
        }
        if report_age_ms > SAFE {
            return Err("入力レベルの時刻が範囲外です".into());
        }
        if publication.waveform.is_some() {
            self.waveform.clone_from(&publication.waveform);
        }
        Ok(InputLevels {
            schema_version: publication.schema_version,
            owner_id: publication.owner_id,
            revision: publication.revision,
            report_age_ms,
            microphone: publication.microphone,
            system: publication.system,
            waveform: publication.waveform,
        })
    }
}

/// The longest accepted publication line, newline included. The helper never
/// writes a longer one and the reader skips a longer one to its newline.
pub const LINE_LIMIT: usize = LIMIT as usize;
/// A published line is the same JSON object that `input-levels.json` held, so
/// it starts with `{` whatever the writer's key order is. Any other line the
/// helper prints (for example a final path) is ignored.
const LINE_PREFIX: &[u8] = b"{";

#[derive(Default)]
struct FeedState {
    previous: Option<(Publication, Instant)>,
    // The last accepted waveform, kept across publications that carry none.
    waveform: Option<Waveform>,
    error: Option<String>,
    ignored_lines: u64,
    rejected_lines: u64,
}

/// Counts of lines the reader did not take as a publication.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeedCounts {
    /// Lines that are not publications (for example other helper output).
    pub ignored: u64,
    /// Publications that were malformed, oversized, out of order or foreign.
    pub rejected: u64,
}

/// The newest live telemetry of one capture child, delivered as JSON lines on
/// its standard output. Nothing here touches the disk: a publication is held
/// in memory with the time this process received it, so its age never depends
/// on a file replacement or on when a reader happened to poll.
pub struct LevelFeed {
    owner: String,
    state: Mutex<FeedState>,
}
impl LevelFeed {
    pub fn new(owner: &str) -> Result<Arc<Self>, String> {
        if !valid_owner(owner) {
            return Err("入力確認の録音IDが不正です".into());
        }
        Ok(Arc::new(Self {
            owner: owner.into(),
            state: Mutex::default(),
        }))
    }
    fn state(&self) -> std::sync::MutexGuard<'_, FeedState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Takes one line without its newline. A bad publication is recorded as the
    /// current error, which the next valid publication clears; the previous
    /// valid publication and the confirmed waveform are never replaced by it.
    pub fn accept_line(&self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut state = self.state();
        if !line.starts_with(LINE_PREFIX) {
            state.ignored_lines += 1;
            return;
        }
        match self.admit(&mut state, line) {
            Ok(()) => state.error = None,
            Err(message) => {
                state.rejected_lines += 1;
                state.error = Some(message);
            }
        }
    }
    fn admit(&self, state: &mut FeedState, line: &[u8]) -> Result<(), String> {
        if line.len() >= LINE_LIMIT {
            return Err("入力レベルの行が長すぎます".into());
        }
        let publication = parse(line, &self.owner)?;
        if let Some((previous, _)) = &state.previous {
            if publication.revision < previous.revision {
                return Err("入力レベルの対象または版が逆行しました".into());
            }
            if publication.revision == previous.revision {
                // A repeated line carries nothing new and must not refresh it.
                return if &publication == previous {
                    Ok(())
                } else {
                    Err("同じ入力レベルの版に異なる測定値があります".into())
                };
            }
            if let (Some(next), Some(earlier)) = (&publication.waveform, &state.waveform) {
                if !next.follows(earlier) {
                    return Err("入力レベルの確定した波形が変更または逆行しました".into());
                }
            }
        }
        if publication.waveform.is_some() {
            state.waveform.clone_from(&publication.waveform);
        }
        state.previous = Some((publication, Instant::now()));
        Ok(())
    }
    /// The newest valid publication, aged from its arrival here, or the reason
    /// the newest line was refused (or that none has arrived).
    pub fn latest(&self) -> Result<InputLevels, String> {
        let state = self.state();
        if let Some(message) = &state.error {
            return Err(message.clone());
        }
        let (publication, received) = state
            .previous
            .as_ref()
            .ok_or("入力レベルはまだ届いていません")?;
        let report_age_ms = u64::try_from(received.elapsed().as_millis().saturating_add(1))
            .ok()
            .filter(|v| *v <= SAFE)
            .ok_or("入力レベルの時刻が範囲外です")?;
        Ok(InputLevels {
            schema_version: publication.schema_version,
            owner_id: publication.owner_id.clone(),
            revision: publication.revision,
            report_age_ms,
            microphone: publication.microphone.clone(),
            system: publication.system.clone(),
            waveform: publication.waveform.clone(),
        })
    }
    pub fn counts(&self) -> FeedCounts {
        let state = self.state();
        FeedCounts {
            ignored: state.ignored_lines,
            rejected: state.rejected_lines,
        }
    }
    /// Reads lines until the stream ends (the child exited or closed it). A line
    /// beyond `LINE_LIMIT` is discarded up to its newline; an unterminated last
    /// line is never a publication.
    pub fn pump(&self, reader: impl Read) {
        let mut reader = std::io::BufReader::with_capacity(8192, reader);
        let mut line = Vec::new();
        let mut oversized = false;
        let mut publication = false;
        loop {
            let buffer = match reader.fill_buf() {
                Ok([]) => return,
                Ok(buffer) => buffer,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            let newline = buffer.iter().position(|byte| *byte == b'\n');
            let end = newline.unwrap_or(buffer.len());
            if !oversized {
                if line.len() + end >= LINE_LIMIT {
                    // Only what looked like a publication is a rejected one.
                    publication = line.iter().zip(LINE_PREFIX).all(|(a, b)| a == b);
                    oversized = true;
                    line.clear();
                } else {
                    line.extend_from_slice(&buffer[..end]);
                }
            }
            reader.consume(end + usize::from(newline.is_some()));
            if newline.is_some() {
                if oversized {
                    let mut state = self.state();
                    if publication {
                        state.rejected_lines += 1;
                        state.error = Some("入力レベルの行が長すぎます".into());
                    } else {
                        state.ignored_lines += 1;
                    }
                } else {
                    self.accept_line(&line);
                }
                line.clear();
                oversized = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::fs;
    use std::fs::OpenOptions;
    const OWNER: &str = "735027d4-a03e-43d3-830a-21e767dfaf88";
    fn report() -> Value {
        json!({"schemaVersion":2,"ownerId":OWNER,"revision":1,
            "microphone":{"state":"measured","windowFrames":1024,"ageMs":10,"rms":0.5,"peak":2},
            "system":{"state":"waiting","windowFrames":null,"ageMs":null,"rms":null,"peak":null},
            "waveform":{"binMs":250,"elapsedMs":1000,
                "microphone":{"firstBin":0,"bins":[312,0,null]},
                "system":{"firstBin":0,"bins":[-1,840,null]}}})
    }
    fn quiet() -> Value {
        json!({"state":"quiet","windowFrames":null,"ageMs":null,"rms":null,"peak":null})
    }
    fn waveform(first_bin: u64, microphone: Value, system: Value) -> Value {
        json!({"binMs":250,"elapsedMs":60_000,
            "microphone":{"firstBin":first_bin,"bins":microphone},
            "system":{"firstBin":first_bin,"bins":system}})
    }
    fn accepted(value: &Value) -> bool {
        parse(&serde_json::to_vec(value).unwrap(), OWNER).is_ok()
    }
    fn directory() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        (temp, path)
    }
    fn write(path: &Path, value: &Value) {
        fs::write(
            path.join("input-levels.json"),
            serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
    }
    #[test]
    fn both_tracks_keep_exact_received_amplitude_and_unknown_nulls() {
        let r = parse(&serde_json::to_vec(&report()).unwrap(), OWNER).unwrap();
        assert_eq!(r.microphone.rms, Some(0.5));
        assert_eq!(r.microphone.peak, Some(2.0));
        assert_eq!(r.system.state, "waiting");
        assert_eq!(r.system.rms, None);
        let mut silence = report();
        silence["microphone"]["rms"] = json!(0);
        silence["microphone"]["peak"] = json!(0);
        assert_eq!(
            parse(&serde_json::to_vec(&silence).unwrap(), OWNER)
                .unwrap()
                .microphone
                .state,
            "measured"
        );
    }
    #[test]
    fn strict_owner_version_and_measurement_shape_reject_invented_values() {
        let mut invalid = Vec::new();
        for (key, value) in [
            ("schemaVersion", json!(1)),
            ("schemaVersion", json!(3)),
            ("ownerId", json!(OWNER.to_uppercase())),
            ("revision", json!(0)),
            ("revision", json!(SAFE + 1)),
            ("unknown", json!(1)),
        ] {
            let mut r = report();
            r[key] = value;
            invalid.push(r);
        }
        for (key, value) in [
            ("windowFrames", json!(0)),
            ("windowFrames", json!(1_000_001)),
            ("ageMs", json!(-1)),
            ("ageMs", json!(SAFE + 1)),
            ("ageMs", json!(0.1)),
            ("rms", json!(-1)),
            ("rms", json!(3)),
            ("peak", json!(17)),
            ("peak", Value::Null),
            ("unknown", json!(1)),
        ] {
            let mut r = report();
            r["microphone"][key] = value;
            invalid.push(r);
        }
        let mut missing = report();
        missing["system"].as_object_mut().unwrap().remove("rms");
        invalid.push(missing);
        let mut fabricated = report();
        fabricated["system"]["rms"] = json!(0);
        invalid.push(fabricated);
        for r in invalid {
            assert!(
                parse(&serde_json::to_vec(&r).unwrap(), OWNER).is_err(),
                "{r}"
            );
        }
        assert!(parse(b"", OWNER).is_err());
        assert!(parse(&vec![b' '; LIMIT as usize + 1], OWNER).is_err());
        assert!(parse(
            &serde_json::to_vec(&report()).unwrap(),
            "735027d4-a03e-43d3-830a-21e767dfaf89"
        )
        .is_err());
    }
    #[test]
    fn waveform_v2_is_read_exactly() {
        let (_temp, path) = directory();
        write(&path, &report());
        let read = LevelReader::default().read(&path, OWNER).unwrap();
        let sent = serde_json::to_value(read).unwrap();
        assert_eq!(sent["schemaVersion"], 2);
        assert_eq!(sent["waveform"], report()["waveform"]);

        let mut absent = report();
        absent["waveform"] = Value::Null;
        write(&path, &absent);
        let read = LevelReader::default().read(&path, OWNER).unwrap();
        let sent = serde_json::to_value(read).unwrap();
        assert_eq!(sent.get("waveform"), Some(&Value::Null));

        for (first_bin, microphone, system) in [
            (0, json!([]), json!([])),
            (7, json!(vec![1000; 120]), json!(vec![-1; 120])),
            (SAFE - 1, json!([0]), json!([1000])),
        ] {
            let mut r = report();
            r["waveform"] = waveform(first_bin, microphone, system);
            assert!(accepted(&r), "{r}");
        }
    }
    #[test]
    fn quiet_track_is_system_only_with_nulls() {
        let mut r = report();
        r["system"] = quiet();
        let (_temp, path) = directory();
        write(&path, &r);
        let read = LevelReader::default().read(&path, OWNER).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap()["system"], quiet());

        let mut microphone = report();
        microphone["microphone"] = quiet();
        assert!(!accepted(&microphone));
        for (key, value) in [
            ("windowFrames", json!(480)),
            ("ageMs", json!(12)),
            ("rms", json!(0)),
            ("peak", json!(0)),
        ] {
            let mut r = report();
            r["system"] = quiet();
            r["system"][key] = value;
            assert!(!accepted(&r), "{r}");
        }
    }
    #[test]
    fn waveform_shape_rejects_invalid() {
        assert!(accepted(&report()));
        let mut invalid = Vec::new();
        let mut old = report();
        old["schemaVersion"] = json!(1);
        old.as_object_mut().unwrap().remove("waveform");
        invalid.push(old);
        for (key, value) in [
            ("binMs", json!(249)),
            ("binMs", json!(500)),
            ("elapsedMs", json!(-1)),
            ("elapsedMs", json!(0.5)),
            ("elapsedMs", Value::Null),
            ("elapsedMs", json!(SAFE + 1)),
            ("unknown", json!(1)),
        ] {
            let mut r = report();
            r["waveform"][key] = value;
            invalid.push(r);
        }
        for lane in ["microphone", "system"] {
            for element in [
                json!(1001),
                json!(-2),
                json!(1.5),
                json!(1.0),
                json!("1"),
                json!(true),
                json!(65_536),
            ] {
                let mut r = report();
                r["waveform"][lane]["bins"][1] = element;
                invalid.push(r);
            }
            for (key, value) in [
                ("firstBin", json!(-1)),
                ("firstBin", json!(0.5)),
                ("firstBin", Value::Null),
                ("bins", Value::Null),
                ("unknown", json!(1)),
            ] {
                let mut r = report();
                r["waveform"][lane][key] = value;
                invalid.push(r);
            }
            for key in ["firstBin", "bins"] {
                let mut r = report();
                r["waveform"][lane].as_object_mut().unwrap().remove(key);
                invalid.push(r);
            }
            // The two lanes must reach the same finalized end.
            let mut later = report();
            later["waveform"][lane]["firstBin"] = json!(1);
            invalid.push(later);
            // A struct must not be accepted in its positional array form.
            let mut positional = report();
            positional["waveform"][lane] = json!([0, [312, 0, null]]);
            invalid.push(positional);
        }
        let mut quiet_microphone = report();
        quiet_microphone["waveform"]["microphone"]["bins"][0] = json!(-1);
        invalid.push(quiet_microphone);
        for (first_bin, bins) in [(0, json!(vec![0; 121])), (SAFE, json!([0]))] {
            let mut r = report();
            r["waveform"] = waveform(first_bin, bins.clone(), bins);
            invalid.push(r);
        }
        for key in ["binMs", "elapsedMs", "microphone", "system"] {
            let mut r = report();
            r["waveform"].as_object_mut().unwrap().remove(key);
            invalid.push(r);
        }
        let mut missing = report();
        missing.as_object_mut().unwrap().remove("waveform");
        invalid.push(missing);
        let mut positional = report();
        positional["waveform"] = json!([
            250,
            1000,
            {"firstBin":0,"bins":[]},
            {"firstBin":0,"bins":[]}
        ]);
        invalid.push(positional);
        for r in invalid {
            assert!(!accepted(&r), "{r}");
        }
    }
    #[test]
    fn elapsed_below_through_is_accepted() {
        let mut r = report();
        r["waveform"] = waveform(400, json!([1, 2]), json!([-1, null]));
        r["waveform"]["elapsedMs"] = json!(0);
        assert!(accepted(&r));
    }
    #[test]
    fn bins_never_change_or_go_back_across_revisions() {
        let (_temp, path) = directory();
        let mut reader = LevelReader::default();
        let mut read = |revision: u64, bins: Value| {
            let mut r = report();
            r["revision"] = json!(revision);
            r["waveform"] = bins;
            write(&path, &r);
            reader.read(&path, OWNER).map(|_| ())
        };
        let first = || waveform(10, json!([312, 0, null]), json!([-1, 840, null]));
        read(1, Value::Null).unwrap();
        read(2, first()).unwrap();
        read(3, first()).unwrap();
        // The ring moved on: only the bins present in both publications compare.
        let moved = || waveform(11, json!([0, null, 5]), json!([840, null, 12]));
        read(4, moved()).unwrap();
        for changed in [
            waveform(11, json!([1, null, 5]), json!([840, null, 12])),
            waveform(11, json!([0, null, 5]), json!([-1, null, 12])),
            // A published gap is final too, in either lane.
            waveform(11, json!([0, 7, 5]), json!([840, null, 12])),
            waveform(11, json!([0, null, 5]), json!([840, -1, 12])),
            waveform(11, json!([0, null, null]), json!([840, null, 12])),
            // The finalized end never goes back.
            waveform(11, json!([0, null]), json!([840, null])),
            waveform(0, json!([]), json!([])),
        ] {
            assert!(read(5, changed.clone()).is_err(), "{changed}");
        }
        // A rejected publication leaves the accepted history in place.
        read(5, moved()).unwrap();
        // A publication without a waveform does not forget finalized bins.
        read(6, Value::Null).unwrap();
        assert!(read(7, waveform(11, json!([9, null, 5]), json!([840, null, 12]))).is_err());
        assert!(read(7, waveform(11, json!([0, null]), json!([840, null]))).is_err());
        read(7, moved()).unwrap();
        // A jump past every retained bin has nothing left to compare.
        read(8, waveform(500, json!([null, 3]), json!([null, -1]))).unwrap();
        assert!(read(9, moved()).is_err());
    }
    #[test]
    fn polling_same_publication_and_rewriting_its_mtime_never_refreshes_it() {
        let (_temp, path) = directory();
        write(&path, &report());
        let mut reader = LevelReader::default();
        let first = reader.read(&path, OWNER).unwrap();
        // Advance the retained heartbeat's monotonic age, independently of
        // scheduler delays and filesystem timestamp resolution.
        reader.previous.as_mut().unwrap().2 -= std::time::Duration::from_millis(30);
        write(&path, &report());
        let second = reader.read(&path, OWNER).unwrap();
        assert_eq!(first.revision, second.revision);
        assert!(second.report_age_ms >= first.report_age_ms + 25);
        let mut next = report();
        next["revision"] = json!(2);
        write(&path, &next);
        assert_eq!(reader.read(&path, OWNER).unwrap().revision, 2);
        write(&path, &report());
        assert!(reader.read(&path, OWNER).is_err());
    }
    #[test]
    fn contradictory_same_revision_and_future_publication_time_are_rejected() {
        let (_temp, path) = directory();
        write(&path, &report());
        let mut reader = LevelReader::default();
        reader.read(&path, OWNER).unwrap();
        let mut changed = report();
        changed["microphone"]["peak"] = json!(1);
        write(&path, &changed);
        assert!(reader.read(&path, OWNER).is_err());
        write(&path, &report());
        let file = OpenOptions::new()
            .write(true)
            .open(path.join("input-levels.json"))
            .unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(SystemTime::now() + std::time::Duration::from_secs(3600)),
        )
        .unwrap();
        assert!(reader.read(&path, OWNER).is_err());
    }
    #[test]
    fn missing_directory_and_oversized_or_in_place_changed_payload_fail_closed() {
        let (_temp, path) = directory();
        let mut reader = LevelReader::default();
        assert!(reader.read(&path, OWNER).is_err());
        fs::create_dir(path.join("input-levels.json")).unwrap();
        assert!(reader.read(&path, OWNER).is_err());
        fs::remove_dir(path.join("input-levels.json")).unwrap();
        fs::write(
            path.join("input-levels.json"),
            vec![b' '; LIMIT as usize + 1],
        )
        .unwrap();
        assert!(reader.read(&path, OWNER).is_err());
        fs::write(path.join("input-levels.json"), b"{invalid}").unwrap();
        assert!(reader.read(&path, OWNER).is_err());
    }
    #[test]
    fn symlink_file_parent_and_hard_link_never_supply_telemetry() {
        use mon_native::test_support::symlink;
        let (temp, path) = directory();
        let real = path.join("real");
        fs::create_dir(&real).unwrap();
        write(&real, &report());
        let link = path.join("link");
        if !symlink(&real, &link) {
            return;
        }
        let mut reader = LevelReader::default();
        assert!(reader.read(&link, OWNER).is_err());
        assert!(open_capture_file(&link, "input-levels.json").is_err());
        if symlink(
            real.join("input-levels.json"),
            path.join("input-levels.json"),
        ) {
            assert!(reader.read(&path, OWNER).is_err());
            fs::remove_file(path.join("input-levels.json")).unwrap();
        }
        fs::hard_link(
            real.join("input-levels.json"),
            path.join("input-levels.json"),
        )
        .unwrap();
        assert!(reader.read(&path, OWNER).is_err());
        drop(temp);
    }
    #[test]
    fn hard_link_added_after_opening_never_supplies_telemetry() {
        let (_temp, path) = directory();
        write(&path, &report());
        let file = open_capture_file(&path, "input-levels.json").unwrap();
        fs::hard_link(path.join("input-levels.json"), path.join("alias")).unwrap();
        assert!(LevelReader::default().read_file(file, OWNER).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn fifo_is_rejected_without_blocking_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let (_temp, path) = directory();
        let fifo = path.join("input-levels.json");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(LevelReader::default().read(&path, OWNER).is_err());
    }
    fn line(value: &Value) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(value).unwrap();
        bytes.push(b'\n');
        bytes
    }
    fn pumped(feed: &LevelFeed, bytes: &[u8]) {
        feed.pump(bytes);
    }
    // A reader that hands out one byte at a time, as a slow pipe may.
    struct Dribble<'a>(&'a [u8]);
    impl Read for Dribble<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let Some((first, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            buffer[0] = *first;
            self.0 = rest;
            Ok(1)
        }
    }
    #[test]
    fn feed_takes_publication_lines_and_ages_them_from_arrival() {
        let feed = LevelFeed::new(OWNER).unwrap();
        assert!(feed.latest().is_err(), "nothing has arrived yet");
        pumped(&feed, &line(&report()));
        let first = feed.latest().unwrap();
        let sent = serde_json::to_value(&first).unwrap();
        assert_eq!(sent["waveform"], report()["waveform"]);
        assert_eq!(sent["revision"], 1);
        assert!(first.report_age_ms >= 1 && first.report_age_ms < 1000);
        std::thread::sleep(std::time::Duration::from_millis(30));
        // The same publication only grows older; reading never refreshes it.
        assert!(feed.latest().unwrap().report_age_ms >= first.report_age_ms + 25);
        let mut next = report();
        next["revision"] = json!(2);
        pumped(&feed, &line(&next));
        assert_eq!(feed.latest().unwrap().revision, 2);
        assert!(feed.latest().unwrap().report_age_ms < 25);
        assert_eq!(feed.counts(), FeedCounts::default());
    }
    #[test]
    fn feed_reads_lines_split_across_reads_and_ignores_an_unterminated_tail() {
        let feed = LevelFeed::new(OWNER).unwrap();
        let mut bytes = line(&report());
        bytes.extend_from_slice(b"{\"schemaVersion\":2,\"ownerId\"");
        feed.pump(Dribble(&bytes));
        assert_eq!(feed.latest().unwrap().revision, 1);
        assert_eq!(feed.counts(), FeedCounts::default());
    }
    #[test]
    fn feed_ignores_other_output_and_reports_refused_publications() {
        let feed = LevelFeed::new(OWNER).unwrap();
        pumped(&feed, &line(&report()));
        pumped(&feed, b"/Users/example/capture/manifest.json\n\nnot json\n");
        assert_eq!(
            feed.counts(),
            FeedCounts {
                ignored: 3,
                rejected: 0
            }
        );
        assert_eq!(
            feed.latest().unwrap().revision,
            1,
            "other output is not an error"
        );
        // A malformed publication shows as the current error, then recovers.
        pumped(&feed, b"{\"schemaVersion\":2,\"broken\n");
        assert!(feed.latest().is_err());
        let mut next = report();
        next["revision"] = json!(2);
        pumped(&feed, &line(&next));
        assert_eq!(feed.latest().unwrap().revision, 2);
        assert_eq!(feed.counts().rejected, 1);
    }
    #[test]
    fn feed_rejects_foreign_reversed_and_contradictory_publications() {
        let feed = LevelFeed::new(OWNER).unwrap();
        let mut second = report();
        second["revision"] = json!(5);
        pumped(&feed, &line(&second));
        let mut foreign = report();
        foreign["ownerId"] = json!("735027d4-a03e-43d3-830a-21e767dfaf89");
        foreign["revision"] = json!(6);
        let mut reversed = report();
        reversed["revision"] = json!(4);
        let mut changed = second.clone();
        changed["microphone"]["rms"] = json!(0.25);
        for bad in [foreign, reversed, changed] {
            pumped(&feed, &line(&bad));
            assert!(feed.latest().is_err(), "{bad}");
            pumped(&feed, &line(&second));
            assert_eq!(
                feed.latest().unwrap().revision,
                5,
                "an identical repeat clears it"
            );
        }
        // The confirmed waveform never changes or goes back.
        let mut rewritten = report();
        rewritten["revision"] = json!(6);
        rewritten["waveform"] = waveform(0, json!([999, 0, null]), json!([-1, 840, null]));
        pumped(&feed, &line(&rewritten));
        assert!(feed.latest().is_err());
        assert_eq!(feed.counts().rejected, 4);
    }
    #[test]
    fn feed_keeps_the_last_waveform_across_publications_without_one() {
        let feed = LevelFeed::new(OWNER).unwrap();
        pumped(&feed, &line(&report()));
        let mut bare = report();
        bare["revision"] = json!(2);
        bare["waveform"] = Value::Null;
        pumped(&feed, &line(&bare));
        let mut later = report();
        later["revision"] = json!(3);
        later["waveform"] = waveform(1, json!([0, null]), json!([840, null]));
        pumped(&feed, &line(&later));
        assert_eq!(feed.latest().unwrap().revision, 3);
        let mut contradicting = report();
        contradicting["revision"] = json!(4);
        contradicting["waveform"] = waveform(1, json!([5, null]), json!([840, null]));
        pumped(&feed, &line(&contradicting));
        assert!(feed.latest().is_err());
    }
    #[test]
    fn feed_skips_an_oversized_line_to_its_newline_and_keeps_reading() {
        let feed = LevelFeed::new(OWNER).unwrap();
        let mut huge = br#"{"schemaVersion":2,"padding":""#.to_vec();
        huge.resize(LINE_LIMIT * 3 + 17, b'x');
        huge.extend_from_slice(b"\"}\n");
        let mut bytes = line(&report());
        bytes.extend_from_slice(&huge);
        feed.pump(&bytes[..]);
        assert!(
            feed.latest().is_err(),
            "the oversized publication is refused"
        );
        let mut next = report();
        next["revision"] = json!(2);
        pumped(&feed, &line(&next));
        assert_eq!(feed.latest().unwrap().revision, 2);
        // A long line of unrelated output is not an error at all.
        let feed = LevelFeed::new(OWNER).unwrap();
        let mut noise = vec![b'y'; LINE_LIMIT * 2];
        noise.push(b'\n');
        feed.pump(&noise[..]);
        assert_eq!(
            feed.counts(),
            FeedCounts {
                ignored: 1,
                rejected: 0
            }
        );
        assert!(LevelFeed::new("../outside").is_err());
    }
    #[test]
    fn feed_line_limit_counts_the_newline() {
        let feed = LevelFeed::new(OWNER).unwrap();
        // Pad the JSON with trailing spaces: still valid, and exactly at the limit.
        let mut value = report();
        value["revision"] = json!(2);
        let mut text = serde_json::to_string(&value).unwrap();
        text.push_str(&" ".repeat(LINE_LIMIT - 1 - text.len()));
        pumped(&feed, format!("{text}\n").as_bytes());
        assert_eq!(feed.latest().unwrap().revision, 2);
        value["revision"] = json!(3);
        let mut text = serde_json::to_string(&value).unwrap();
        text.push_str(&" ".repeat(LINE_LIMIT - text.len()));
        pumped(&feed, format!("{text}\n").as_bytes());
        assert!(feed.latest().is_err(), "one byte over is refused");
    }
    #[test]
    #[ignore = "requires Swift-generated PCM telemetry through make check-input-levels"]
    fn swift_generated_input_levels_read_independent_pcm_measurements() {
        let directory =
            std::path::PathBuf::from(std::env::var("MON_INPUT_LEVEL_FIXTURE_DIR").unwrap())
                .canonicalize()
                .unwrap();
        // The helper writes one JSON line to its stdout. Hand exactly that line
        // to the feed, as the app does with the helper's output.
        let bytes = std::fs::read(directory.join("input-levels.line")).unwrap();
        assert_eq!(bytes.last(), Some(&b'\n'), "a line ends with a newline");
        assert_eq!(bytes.iter().filter(|b| **b == b'\n').count(), 1);
        assert!(bytes.len() < LINE_LIMIT, "newline included");
        let feed = LevelFeed::new(OWNER).unwrap();
        feed.accept_line(&bytes[..bytes.len() - 1]);
        assert_eq!(feed.counts(), FeedCounts::default());
        let r = feed.latest().unwrap();
        assert_eq!(r.schema_version, 2);
        assert_eq!(r.waveform, None);
        assert_eq!(r.microphone.state, "measured");
        assert_eq!(r.microphone.window_frames, Some(2));
        assert_eq!(r.microphone.age_ms, Some(10));
        assert_eq!(r.microphone.peak, Some(0.5));
        assert!((r.microphone.rms.unwrap() - (0.15625_f64).sqrt()).abs() < 1e-12);
        assert_eq!(r.system.state, "measured");
        assert_eq!(r.system.rms, Some(0.0));
        assert_eq!(r.system.peak, Some(0.0));
        assert!(!directory.join("microphone.caf").exists());
        // The same bytes through `pump` are taken as the same publication.
        let pumped = LevelFeed::new(OWNER).unwrap();
        pumped.pump(&bytes[..]);
        assert_eq!(pumped.latest().unwrap().microphone.peak, Some(0.5));
    }
}
