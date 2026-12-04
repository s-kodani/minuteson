use mon_storage::storage::{recording_generations, Storage};
use std::path::{Path, PathBuf};

/// Validate the empty managed output directory before allocating its first generation.
pub fn prepare_initial_generation(
    storage: &Storage,
    relative: &Path,
    session_id: &str,
) -> Result<PathBuf, String> {
    let output = storage.managed_path(relative)?;
    std::fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let root = storage
        .managed_path(Path::new("meetings"))?
        .parent()
        .ok_or("保存先が不正です")?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if output.canonicalize().map_err(|error| error.to_string())? != root.join(relative) {
        return Err("録音先が管理領域外です".into());
    }
    if std::fs::read_dir(&output)
        .map_err(|error| error.to_string())?
        .next()
        .is_some()
    {
        return Err("録音先に既存ファイルがあります".into());
    }
    recording_generations::allocate(&output, session_id)
}
