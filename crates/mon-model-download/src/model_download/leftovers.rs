//! Removes what no later preparation reads: interrupted downloads, which are
//! never resumed, and the copies that earlier versions made of the archives that
//! the app itself carries.
//! Downloaded archives stay, because another preparation can reuse them.
use super::*;

/// Returns how many operations lost files. The caller makes sure that no model
/// preparation runs meanwhile.
pub fn remove(staging_root: &Path, stopping: &impl Fn() -> bool) -> Result<usize, String> {
    let entries = match std::fs::read_dir(staging_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.to_string()),
    };
    let mut count = 0;
    let mut failure = None;
    for entry in entries {
        if stopping() {
            break;
        }
        let entry = entry.map_err(|e| e.to_string())?;
        // A link is not a directory here, so nothing outside is followed.
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir()
            || !entry.file_name().to_str().is_some_and(|name| {
                uuid::Uuid::parse_str(name).is_ok_and(|id| id.to_string() == name)
            })
        {
            continue;
        }
        match remove_from(&entry.path()) {
            Ok(removed) => count += usize::from(removed),
            Err(error) => failure = Some(error),
        }
    }
    failure.map_or(Ok(count), Err)
}

fn remove_from(operation: &Path) -> Result<bool, String> {
    if let Err(error) = std::fs::symlink_metadata(operation.join(COMPLETE)) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error.to_string());
        }
        std::fs::remove_dir_all(operation).map_err(|e| e.to_string())?;
        return Ok(true);
    }
    let archives = operation.join("archives");
    if !std::fs::symlink_metadata(&archives).is_ok_and(|m| m.is_dir()) {
        return Ok(false);
    }
    let (intent, _): (Intent, _) = read_record(operation, INTENT, MAX_RECIPE + 1024)?;
    let mut removed = false;
    for (index, source) in intent.recipe.sources.iter().enumerate() {
        if source.archive.is_none() || !crate::model_download_recipe::is_bundled(&source.url) {
            continue;
        }
        match std::fs::remove_file(archives.join(format!("source-{index}.tar"))) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(removed)
}
