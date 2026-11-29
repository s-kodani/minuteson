//! 録音のファイル証拠と資産登録。
use rusqlite::{params, Connection};
use std::path::PathBuf;
use uuid::Uuid;

pub(super) struct CapturedFile {
    pub(super) relative: PathBuf,
    pub(super) size_bytes: i64,
    pub(super) hash: String,
}

pub(super) fn insert_capture_asset(
    connection: &Connection,
    meeting_id: &str,
    file: &CapturedFile,
    media_type: &str,
    now: i64,
) -> Result<String, String> {
    let id = Uuid::new_v4().to_string();
    let path = file
        .relative
        .to_str()
        .ok_or("録音ファイルのパスが不正です")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    connection.execute(
        "INSERT INTO file_assets (id, meeting_id, storage_scope, relative_path, media_type, size_bytes, hash_algorithm, content_hash, state, created_at, updated_at) VALUES (?1, ?2, 'meeting', ?3, ?4, ?5, 'sha256', ?6, 'ready', ?7, ?7)",
        params![id, meeting_id, path, media_type, file.size_bytes, file.hash, now],
    ).map_err(|error| error.to_string())?;
    Ok(id)
}
