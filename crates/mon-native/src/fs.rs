//! Basic filesystem operations used by native adapters.
use std::{fs::File, io, path::Path};

/// Rebuild portable DB paths using native components before appending to an
/// extended-length Windows root (where '/' is a literal component character).
pub fn join(root: &Path, relative: impl AsRef<Path>) -> std::path::PathBuf {
    let mut result = root.to_path_buf();
    for component in relative.as_ref().components() {
        result.push(component.as_os_str());
    }
    result
}

pub fn read_exact_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(bytes, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < bytes.len() {
            let count = file.seek_read(&mut bytes[done..], offset + done as u64)?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            done += count;
        }
        Ok(())
    }
}

pub fn sync_file(path: &Path) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.write(true);
    options
        .open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())
}
