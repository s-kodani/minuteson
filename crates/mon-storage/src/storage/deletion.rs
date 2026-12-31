//! Meeting deletion is staged: consent, fixed file removal, then row removal.
//! User-facing deletion requires shared admission and explicit scope review.

#[cfg(any(unix, windows))]
pub(super) fn history_database_identity(
    storage: &super::Storage,
) -> Result<mon_native::identity::Identity, String> {
    storage
        .managed_anchor
        .identity()
        .map(|(_, database)| database)
}

#[cfg(any(unix, windows))]
pub mod audio;
#[cfg(any(unix, windows))]
pub(in crate::storage) mod audio_supersession;
#[cfg(any(unix, windows))]
pub mod automatic;
#[cfg(any(unix, windows))]
pub(in crate::storage) mod completion;
pub(in crate::storage) mod database;
#[cfg(any(unix, windows))]
mod directory_scope;

pub(in crate::storage) mod fence;
#[cfg(any(unix, windows))]
mod files;
#[cfg(unix)]
pub(in crate::storage) mod fs;
#[cfg(windows)]
#[path = "deletion/fs_windows.rs"]
pub(in crate::storage) mod fs;
#[cfg(any(unix, windows))]
mod intent;
#[cfg(any(unix, windows))]
pub mod models;
#[cfg(any(unix, windows))]
pub mod operations;
#[cfg(any(target_os = "macos", windows))]
pub mod relocation;
#[cfg(any(unix, windows))]
pub(in crate::storage) mod removal;
#[cfg(any(unix, windows))]
mod renewal;
#[cfg(any(target_os = "macos", windows))]
pub mod salvage_source;
#[cfg(any(unix, windows))]
pub(in crate::storage) mod startup;
#[cfg(any(unix, windows))]
pub mod verification;

#[cfg(all(test, any(unix, windows)))]
mod database_check_tests;
#[cfg(all(test, any(unix, windows)))]
mod fence_tests;
#[cfg(all(test, any(unix, windows)))]
mod file_tests;
#[cfg(all(test, any(unix, windows)))]
mod intent_tests;
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code))]
mod tests;

#[cfg(all(test, any(unix, windows)))]
thread_local! {
    static ROOT_VERIFICATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// このスレッドで `RootAnchor::verify` を呼んだ回数。一覧が会議の数だけ繰り返さないことを試験する。
#[cfg(all(test, any(unix, windows)))]
pub(in crate::storage) fn root_verifications() -> usize {
    ROOT_VERIFICATIONS.get()
}

/// Reset workspaces use the same handle-bound, no-link traversal as deletion.
#[cfg(any(target_os = "macos", windows))]
pub fn remove_reset_workspace(
    path: &std::path::Path,
    expected: (u64, u64, u64),
) -> Result<(), String> {
    let leaf = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or("初期化作業領域の名前が不正です")?;
    if !leaf.starts_with(".mon-delete-reset-") {
        return Err("初期化作業領域ではありません".into());
    }
    let parent = fs::Directory::root(path.parent().ok_or("作業領域の親がありません")?)?;
    let child = parent.child(leaf)?.ok_or("初期化作業領域がありません")?;
    let identity = child.proof()?.identity;
    if identity.registered()? != expected {
        return Err("初期化作業領域が差し替えられています".into());
    }
    drop(child);
    parent.remove_reserved_tree(leaf, &identity, &|| false)
}
