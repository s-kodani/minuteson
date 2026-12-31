//! Content hashes kept on disk for files that are not rewritten after they are
//! written. A recorded file is not read again while its size, modification time
//! and identity stay the same. Which files those are, and where their record is
//! kept, is decided by the rule that a higher layer registers; without one,
//! every file is read.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

const VERSION: u32 = 1;
const MAX_RECORD: u64 = 1024 * 1024;
static RULE: OnceLock<Rule> = OnceLock::new();

/// Where the record of one file is kept.
pub struct Target {
    /// Folder that the record describes. A record whose folder is gone is dropped.
    pub subject: PathBuf,
    /// The record file, outside `subject`.
    pub record: PathBuf,
    /// Name of the file inside the record.
    pub name: String,
}
/// Decides from a path alone whether a file is recorded.
pub type Rule = fn(&Path) -> Option<Target>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Record {
    schema_version: u32,
    subject: PathBuf,
    files: BTreeMap<String, Saved>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Saved {
    stamp: String,
    sha256: String,
}

/// The first rule registered in a process stays.
pub fn register(rule: Rule) {
    let _ = RULE.set(rule);
}
fn target(path: &Path) -> Option<Target> {
    RULE.get()?(path)
}
fn read(file: &Path) -> Option<Record> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(MAX_RECORD)
        .read_to_end(&mut bytes)
        .ok()?;
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    (record.schema_version == VERSION).then_some(record)
}
/// Size, modification time and identity, as [`super::stamp`] joins them. The
/// first part is the device number, which macOS may change across restarts.
fn same_file(saved: &str, current: &str) -> bool {
    if cfg!(target_os = "macos") {
        saved.split_once(':').map(|s| s.1) == current.split_once(':').map(|s| s.1)
    } else {
        saved == current
    }
}
pub(super) fn lookup(path: &Path, stamp: &str) -> Option<String> {
    let target = target(path)?;
    let saved = read(&target.record)?.files.remove(&target.name)?;
    (same_file(&saved.stamp, stamp) && mon_core::hash::is_sha256_hex(&saved.sha256))
        .then_some(saved.sha256)
}
/// Keeps what was just read. A record that cannot be written only costs
/// another read, so it does not fail the operation.
pub(super) fn save(path: &Path, stamp: &str, sha256: &str) {
    if let Some(target) = target(path) {
        let _ = write(target, stamp, sha256);
    }
}
fn write(target: Target, stamp: &str, sha256: &str) -> io::Result<()> {
    let mut record = read(&target.record).unwrap_or_else(|| Record {
        schema_version: VERSION,
        subject: target.subject,
        files: BTreeMap::new(),
    });
    // Other content than recorded is a changed file: keep the recorded hash,
    // so that the file is read again, and rejected, until it is restored.
    if record
        .files
        .get(&target.name)
        .is_some_and(|saved| saved.sha256 != sha256 && mon_core::hash::is_sha256_hex(&saved.sha256))
    {
        return Ok(());
    }
    record.files.insert(
        target.name,
        Saved {
            stamp: stamp.into(),
            sha256: sha256.into(),
        },
    );
    let folder = target.record.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    drop_orphans(folder);
    // Replaced as a whole, so a reader never sees a partly written record.
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let temporary = target.record.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let written = std::fs::File::create_new(&temporary)
        .and_then(|mut file| file.write_all(&serde_json::to_vec(&record)?))
        .and_then(|()| std::fs::rename(&temporary, &target.record));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}
fn drop_orphans(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().is_some_and(|e| e == "json")
            && read(&path).is_some_and(|record| {
                std::fs::symlink_metadata(&record.subject)
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            })
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::verification::{physical_hash_bytes, Scope};
    use super::super::Fingerprint;
    use super::*;
    use std::fs::File;

    /// `<root>/recorded/<subject>/<name>` is recorded in `<root>/records/<subject>.json`.
    fn rule(path: &Path) -> Option<Target> {
        let subject = path.ancestors().find(|a| {
            a.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("recorded"))
        })?;
        let folder = subject.file_name()?.to_str()?;
        Some(Target {
            subject: subject.into(),
            record: subject
                .parent()?
                .parent()?
                .join("records")
                .join(format!("{folder}.json")),
            name: path.strip_prefix(subject).ok()?.to_str()?.into(),
        })
    }
    fn recorded(subject: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        register(rule);
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let folder = root.join("recorded").join(subject);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("weights");
        std::fs::write(&file, b"original").unwrap();
        let record = root.join("records").join(format!("{subject}.json"));
        (t, file, record)
    }
    /// One operation of its own: the hash it got and the bytes it read for it.
    fn capture(path: &Path) -> (String, u64) {
        let scope = Scope::enter(true).unwrap();
        let proof = Fingerprint::capture_retained(path, &|| false).unwrap();
        let read = physical_hash_bytes();
        scope.finish(&|| false).unwrap();
        assert_eq!(physical_hash_bytes(), read, "finish must not read");
        (proof.sha256, read)
    }
    fn set_modified(path: &Path, time: std::time::SystemTime) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(time))
            .unwrap();
    }
    fn modified(path: &Path) -> std::time::SystemTime {
        crate::fs::metadata(path).unwrap().modified().unwrap()
    }
    const ORIGINAL: &str = "0682c5f2076f099c34cfdd15a9e063849ed437a49677e6fcc5b4198c76575be5";

    #[test]
    fn a_recorded_file_is_read_only_the_first_time() {
        let (_t, file, record) = recorded("once");
        assert_eq!(capture(&file), (ORIGINAL.into(), 8));
        assert!(record.is_file());
        assert_eq!(capture(&file), (ORIGINAL.into(), 0));
        assert_eq!(capture(&file), (ORIGINAL.into(), 0));
    }
    #[test]
    fn a_file_outside_the_rule_is_read_every_time() {
        register(rule);
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("audio");
        std::fs::write(&file, b"original").unwrap();
        assert_eq!(capture(&file).1, 8);
        assert_eq!(capture(&file).1, 8);
    }
    #[test]
    fn a_new_modification_time_is_read_again_once() {
        let (_t, file, _) = recorded("touched");
        capture(&file);
        set_modified(&file, modified(&file) + std::time::Duration::from_secs(2));
        assert_eq!(capture(&file), (ORIGINAL.into(), 8));
        assert_eq!(capture(&file), (ORIGINAL.into(), 0));
    }
    #[test]
    fn a_replaced_file_with_the_same_size_and_time_is_read_again() {
        let (_t, file, _) = recorded("replaced");
        capture(&file);
        let time = modified(&file);
        std::fs::rename(&file, file.with_extension("old")).unwrap();
        std::fs::write(&file, b"tampered").unwrap();
        set_modified(&file, time);
        let (hash, read) = capture(&file);
        assert_ne!(hash, ORIGINAL);
        assert_eq!(read, 8);
    }
    #[test]
    fn other_content_is_read_every_time_and_never_replaces_the_record() {
        let (_t, file, record) = recorded("changed");
        capture(&file);
        let saved = std::fs::read(&record).unwrap();
        std::fs::write(&file, b"short").unwrap();
        for _ in 0..2 {
            let (hash, read) = capture(&file);
            assert_ne!(hash, ORIGINAL);
            assert_eq!(read, 5);
        }
        assert_eq!(std::fs::read(&record).unwrap(), saved);
    }
    #[test]
    fn a_broken_record_counts_as_none_and_is_rewritten() {
        let (_t, file, record) = recorded("broken");
        capture(&file);
        let valid = std::fs::read_to_string(&record).unwrap();
        for broken in [
            "{".to_string(),
            valid.replace("\"schemaVersion\":1", "\"schemaVersion\":2"),
            valid.replace(ORIGINAL, "not-a-hash"),
        ] {
            std::fs::write(&record, broken).unwrap();
            assert_eq!(capture(&file), (ORIGINAL.into(), 8));
            assert_eq!(capture(&file), (ORIGINAL.into(), 0));
        }
    }
    #[test]
    fn a_record_that_cannot_be_written_does_not_fail_the_read() {
        let (_t, file, record) = recorded("blocked");
        // A file stands where the record folder would be made.
        std::fs::write(record.parent().unwrap(), b"file").unwrap();
        assert_eq!(capture(&file), (ORIGINAL.into(), 8));
        assert_eq!(capture(&file), (ORIGINAL.into(), 8));
    }
    #[test]
    fn a_record_of_a_removed_folder_is_dropped_when_a_record_is_written() {
        let (_t, file, record) = recorded("removed");
        capture(&file);
        let root = record.parent().unwrap().parent().unwrap();
        let kept = root.join("recorded").join("kept");
        std::fs::create_dir(&kept).unwrap();
        std::fs::write(kept.join("weights"), b"original").unwrap();
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
        let unrelated = record.with_file_name("unrelated.json");
        std::fs::write(&unrelated, b"{}").unwrap();
        capture(&kept.join("weights"));
        assert!(!record.exists());
        assert!(record.with_file_name("kept.json").is_file());
        assert!(unrelated.is_file());
    }
}
