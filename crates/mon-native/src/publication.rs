//! Publish reviewed files outside managed storage, bound to the selected destination.
use crate::fs::Metadata;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
struct Fingerprint {
    #[cfg(windows)]
    created: std::time::SystemTime,
    size: u64,
    modified: std::time::SystemTime,
    hash: String,
    #[cfg(any(unix, windows))]
    device: u64,
    #[cfg(any(unix, windows))]
    inode: u64,
}
fn fingerprint_with(
    path: &Path,
    maximum: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Fingerprint>, String> {
    let metadata = match crate::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("保存先は通常ファイルにしてください（リンクやフォルダーは不可）".into());
    }
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err("複数の場所を参照するファイルには書き出せません".into());
        }
    }
    if metadata.len() > maximum {
        return Err("置換対象のファイルが大きすぎます".into());
    }
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    if !same_file(
        &metadata,
        &crate::fs::metadata(&file).map_err(|e| e.to_string())?,
    ) {
        return Err("保存先が変更されました".into());
    }
    let mut hash = Sha256::new();
    let mut bytes = 0_u64;
    let mut buffer = [0_u8; 65536];
    loop {
        if cancelled() {
            return Err("書き出しを中断しました".into());
        }
        let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        bytes = bytes
            .checked_add(count as u64)
            .ok_or("保存先サイズが範囲外です")?;
        if bytes > metadata.len() || bytes > maximum {
            return Err("保存先が変更されました".into());
        }
        hash.update(&buffer[..count]);
    }
    let after = crate::fs::metadata(&file).map_err(|e| e.to_string())?;
    if !same_file(&metadata, &after) || bytes != metadata.len() {
        return Err("保存先が変更されました".into());
    }
    Ok(Some(Fingerprint {
        #[cfg(windows)]
        created: metadata.created().map_err(|e| e.to_string())?,
        size: bytes,
        modified: metadata.modified().map_err(|e| e.to_string())?,
        hash: mon_core::hash::sha256_output_hex(hash.finalize()),
        #[cfg(any(unix, windows))]
        device: {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            metadata.dev()
        },
        #[cfg(any(unix, windows))]
        inode: {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            metadata.ino()
        },
    }))
}
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if a.dev() != b.dev() || a.ino() != b.ino() {
            return false;
        }
    }
    a.is_file() == b.is_file()
        && a.is_dir() == b.is_dir()
        && a.len() == b.len()
        && a.modified().ok() == b.modified().ok()
}
pub struct Destination {
    #[cfg(windows)]
    _pins: Vec<File>,
    pub path: PathBuf,
    parent: PathBuf,
    parent_metadata: Metadata,
    before: Option<Fingerprint>,
    maximum_existing_bytes: u64,
    managed_root: PathBuf,
    extension: String,
}
#[derive(Clone, Debug)]
pub struct PublishError {
    pub published: bool,
    pub message: String,
}
impl Destination {
    pub fn replaces_existing(&self) -> bool {
        self.before.is_some()
    }
    pub fn validate_backup_owner(&self, root: &Path) -> Result<(), String> {
        if self.extension != "monbackup"
            || self.managed_root != root.canonicalize().map_err(|e| e.to_string())?
        {
            return Err("バックアップの保存先確認が別の保存領域または形式に属しています".into());
        }
        Ok(())
    }
    pub fn selected(root: &Path, path: &Path) -> Result<Self, String> {
        Self::selected_with(root, path, "md", 64 * 1024 * 1024, &|| false)
    }
    #[cfg(any(target_os = "macos", windows))]
    pub fn selected_edit_snapshot(root: &Path, path: &Path) -> Result<Self, String> {
        let destination = Self::selected_with(root, path, "json", 0, &|| false)?;
        if destination.replaces_existing() {
            return Err("未保存の入力は新しいファイルに退避してください".into());
        }
        Ok(destination)
    }
    pub fn selected_backup(
        root: &Path,
        path: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        Self::selected_with(root, path, "monbackup", u64::MAX, cancelled)
    }
    fn selected_with(
        root: &Path,
        path: &Path,
        extension: &str,
        maximum: u64,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        if !path.is_absolute()
            || path.components().any(|c| matches!(c, Component::ParentDir))
            || !path
                .extension()
                .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(extension))
        {
            let label = match extension {
                "md" => "Markdown",
                "monbackup" => "MinutesOnバックアップ",
                _ => "JSON",
            };
            return Err(format!("絶対パスの{label}保存先を選択してください"));
        }
        let name = path.file_name().ok_or("保存先ファイル名がありません")?;
        #[cfg(windows)]
        let pins = crate::windows_files::parents(path.parent().ok_or("保存先の親がありません")?)?;
        let parent = path
            .parent()
            .ok_or("保存先フォルダーがありません")?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let managed_root = root.canonicalize().map_err(|e| e.to_string())?;
        if parent.starts_with(&managed_root) {
            return Err("アプリ管理データの中へは書き出せません".into());
        }
        let parent_metadata = crate::fs::symlink_metadata(&parent).map_err(|e| e.to_string())?;
        if !parent_metadata.is_dir() {
            return Err("保存先フォルダーがありません".into());
        }
        let path = parent.join(name);
        let before = fingerprint_with(&path, maximum, cancelled)?;
        Ok(Self {
            #[cfg(windows)]
            _pins: pins,
            path,
            parent,
            parent_metadata,
            before,
            maximum_existing_bytes: maximum,
            managed_root,
            extension: extension.into(),
        })
    }
    pub fn publish(&self, bytes: &[u8]) -> Result<(), PublishError> {
        self.publish_with(
            |file| file.write_all(bytes).map_err(|e| e.to_string()),
            &|| false,
        )
    }
    pub fn publish_with(
        &self,
        write: impl FnOnce(&mut File) -> Result<(), String>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), PublishError> {
        let mut published = false;
        let result = (|| -> Result<(), String> {
            let mut temporary = tempfile::Builder::new()
                .prefix(".mon-export-")
                .suffix(".part")
                .tempfile_in(&self.parent)
                .map_err(|e| e.to_string())?;
            #[cfg(windows)]
            crate::windows_files::set_private(temporary.path())?;
            write(temporary.as_file_mut())?;
            temporary.as_file().sync_all().map_err(|e| e.to_string())?;
            // Directory mtime/size changes when our temporary file is created;
            // compare its identity, not those mutable fields.
            let current = crate::fs::symlink_metadata(&self.parent).map_err(|e| e.to_string())?;
            #[cfg(any(unix, windows))]
            {
                #[cfg(unix)]
                use std::os::unix::fs::MetadataExt;
                if self.parent_metadata.dev() != current.dev()
                    || self.parent_metadata.ino() != current.ino()
                {
                    return Err("保存先フォルダーが変更されました".into());
                }
            }
            if cancelled() {
                return Err("書き出しを中断しました".into());
            }
            if !current.is_dir()
                || fingerprint_with(&self.path, self.maximum_existing_bytes, cancelled)?
                    != self.before
            {
                return Err("保存先のファイルが変更されました。確認し直してください".into());
            }
            if self.before.is_some() {
                temporary.persist(&self.path).map_err(|e| e.to_string())?;
            } else {
                temporary
                    .persist_noclobber(&self.path)
                    .map_err(|e| e.to_string())?;
            }
            published = true;
            crate::fs::sync_directory(&self.parent)?;
            Ok(())
        })();
        result.map_err(|message| PublishError { published, message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publication_is_atomic_and_rejects_changed_or_managed_targets() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("a.md");
        let selected = Destination::selected(root.path(), &path).unwrap();
        selected.publish(b"first").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        let selected = Destination::selected(root.path(), &path).unwrap();
        std::fs::write(&path, b"other app").unwrap();
        assert!(selected.publish(b"overwrite").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"other app");
        assert!(Destination::selected(root.path(), &root.path().join("data.md")).is_err());
        assert!(Destination::selected(root.path(), &outside.path().join("data.sqlite3")).is_err());
        let selected = Destination::selected(root.path(), &path).unwrap();
        selected.publish(b"confirmed replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"confirmed replacement");
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
    }
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn edit_snapshot_publication_requires_a_new_file_outside_the_meeting_store() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("edits.json");
        let contents = br#"{"schemaVersion":1,"edits":[{"kind":"minutes","input":"draft"}]}"#;
        let selected = Destination::selected_edit_snapshot(root.path(), &path).unwrap();
        selected.publish(contents).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), contents);
        assert!(Destination::selected_edit_snapshot(root.path(), &path).is_err());
        assert!(
            Destination::selected_edit_snapshot(root.path(), &root.path().join("data.json"))
                .is_err()
        );
        let raced = outside.path().join("raced.json");
        let selected = Destination::selected_edit_snapshot(root.path(), &raced).unwrap();
        std::fs::write(&raced, b"outside file").unwrap();
        assert!(selected.publish(contents).is_err());
        assert_eq!(std::fs::read(raced).unwrap(), b"outside file");
    }
    #[cfg(unix)]
    #[test]
    fn links_and_newly_created_targets_are_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("a.md");
        let selected = Destination::selected(root.path(), &path).unwrap();
        std::fs::write(&path, b"new file").unwrap();
        assert!(selected.publish(b"x").is_err());
        let link = outside.path().join("link.md");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Destination::selected(root.path(), &link).is_err());
        std::fs::remove_file(link).unwrap();
        std::fs::hard_link(&path, outside.path().join("hard.md")).unwrap();
        assert!(Destination::selected(root.path(), &path).is_err());
    }
}
