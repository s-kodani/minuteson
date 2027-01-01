//! `app_settings` の行の読み書き。値の上限・版番号・形式の検査とその文言は、設定ごとに呼ぶ側が持つ。
use super::now_ms;
use rusqlite::{params, Connection, OptionalExtension};

/// 保存した値、内容ハッシュ、版番号。行がなければ `None`。
pub(in crate::storage) fn read(
    db: &Connection,
    key: &str,
) -> Result<Option<(String, String, i64)>, String> {
    db.query_row(
        "SELECT value_json,content_hash,lock_version FROM app_settings WHERE key=?1",
        [key],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// `read` と同じ。`max_bytes` を超える値は読み込まず、値を `None` にする。
pub(in crate::storage) fn read_limited(
    db: &Connection,
    key: &str,
    max_bytes: i64,
) -> Result<Option<(Option<String>, String, i64)>, String> {
    db.query_row(
        "SELECT CASE WHEN length(CAST(value_json AS BLOB))<=?2 THEN value_json END,content_hash,lock_version FROM app_settings WHERE key=?1",
        params![key, max_bytes],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// 内容ハッシュを付けて、指定の版番号で置き換える。
pub(in crate::storage) fn write(
    db: &Connection,
    key: &str,
    json: &str,
    version: i64,
) -> Result<(), String> {
    let hash = mon_core::hash::sha256_hex(json.as_bytes());
    db.execute(
        "INSERT INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,content_hash=excluded.content_hash,lock_version=excluded.lock_version,updated_at=excluded.updated_at",
        params![key, json, hash, version, now_ms()?],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
