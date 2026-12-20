//! Common prompt text is independent of models; each job freezes its own copy.
use super::*;
use std::sync::atomic::Ordering;

const KEY: &str = "minutes_prompt_preferences";
const MAX_VERSION: i64 = 9_007_199_254_740_991;
pub(crate) const MAX_PROMPT_BYTES: usize = 16 * 1024;
// 固定する作成・統合の指示には、作成用プロンプトの前後に内部の指示が付く。
const MAX_FROZEN_BYTES: usize = MAX_PROMPT_BYTES + 4 * 1024;

fn usable(text: &str, max_bytes: usize) -> bool {
    !text.trim().is_empty() && !text.contains('\0') && text.len() <= max_bytes
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MinutesPromptPreferences {
    pub schema_version: u8,
    pub extract_prompt: String,
    /// 根拠となる発言の引用を議事録に付ける。
    pub citations: bool,
}
impl Default for MinutesPromptPreferences {
    fn default() -> Self {
        Self {
            schema_version: 1,
            extract_prompt: mon_core::job::minutes::DEFAULT_CREATION_PROMPT.into(),
            citations: true,
        }
    }
}
impl MinutesPromptPreferences {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("議事録プロンプト設定の形式版が不正です".into());
        }
        if !usable(&self.extract_prompt, MAX_PROMPT_BYTES) {
            return Err(
                "作成用プロンプトは空白のみを避け、NUL文字を含めずUTF-8で16KiB以内にしてください"
                    .into(),
            );
        }
        Ok(())
    }
}

/// 以前の版は統合用の指示文も保存した。読み込むだけで使わない。
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Stored {
    schema_version: u8,
    extract_prompt: String,
    #[serde(default, rename = "mergePrompt")]
    _merge_prompt: serde::de::IgnoredAny,
    #[serde(default = "citations_by_default")]
    citations: bool,
}
fn citations_by_default() -> bool {
    true
}
impl From<Stored> for MinutesPromptPreferences {
    fn from(stored: Stored) -> Self {
        // 過去の版の既定のまま保存していた文は、今の既定として扱う。編集した文は変えない。
        use mon_core::job::minutes::{previous_default_creation_prompts, DEFAULT_CREATION_PROMPT};
        let extract_prompt =
            if previous_default_creation_prompts().contains(&stored.extract_prompt.as_str()) {
                DEFAULT_CREATION_PROMPT.into()
            } else {
                stored.extract_prompt
            };
        Self {
            schema_version: stored.schema_version,
            extract_prompt,
            citations: stored.citations,
        }
    }
}

/// ジョブに固定する指示文。固定した時点の全文で、再開・再試行はこの全文をそのまま使う。
/// 引用を付けるかはジョブの指示文の版と合わせて固定する。版が内部の指示を含まない
/// 以前のジョブでは、`merge_prompt`が利用者の編集した統合用の指示文の場合がある。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct FrozenMinutesPrompts {
    pub schema_version: u8,
    pub extract_prompt: String,
    pub merge_prompt: String,
}
impl FrozenMinutesPrompts {
    /// 作成と統合の指示に、内部の指示を付けた全文を固定する。
    pub fn compose(creation: &str, citations: bool) -> Self {
        use mon_core::job::minutes::{merge_system_with, with_internal_instructions};
        Self {
            schema_version: 1,
            extract_prompt: with_internal_instructions(creation, citations),
            merge_prompt: with_internal_instructions(
                &merge_system_with(creation, citations),
                citations,
            ),
        }
    }
    /// 内部の指示を実行時に付ける版の固定。
    pub fn compose_for_appended_instructions(creation: &str) -> Self {
        Self {
            schema_version: 1,
            extract_prompt: creation.into(),
            merge_prompt: mon_core::job::minutes::merge_system_with(creation, true),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || !usable(&self.extract_prompt, MAX_FROZEN_BYTES)
            || !usable(&self.merge_prompt, MAX_FROZEN_BYTES)
        {
            return Err("議事録プロンプトの固定条件が不正です".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MinutesPromptPreferencesSnapshot {
    pub id: String,
    pub payload: MinutesPromptPreferences,
    pub lock_version: i64,
    pub defaults: MinutesPromptPreferences,
}

pub fn load(db: &Connection) -> Result<MinutesPromptPreferencesSnapshot, String> {
    let row: Option<(Option<String>, String, i64)> = db.query_row(
        "SELECT CASE WHEN length(CAST(value_json AS BLOB))<=262144 THEN value_json END,content_hash,lock_version FROM app_settings WHERE key=?1",
        [KEY], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional().map_err(|e| e.to_string())?;
    let (payload, lock_version) = match row {
        None => (MinutesPromptPreferences::default(), 0),
        Some((json, hash, version)) => {
            let json = json.ok_or("議事録プロンプト設定の容量が不正です")?;
            if !(1..=MAX_VERSION).contains(&version)
                || mon_core::hash::sha256_hex(json.as_bytes()) != hash
            {
                return Err("保存済み議事録プロンプト設定の版・内容が不正です".into());
            }
            (
                serde_json::from_str::<Stored>(&json)
                    .map_err(|e| e.to_string())?
                    .into(),
                version,
            )
        }
    };
    payload.validate()?;
    Ok(MinutesPromptPreferencesSnapshot {
        id: KEY.into(),
        payload,
        lock_version,
        defaults: MinutesPromptPreferences::default(),
    })
}
impl Storage {
    pub fn minutes_prompt_preferences(&self) -> Result<MinutesPromptPreferencesSnapshot, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        load(&db)
    }
    pub fn save_minutes_prompt_preferences(
        &self,
        expected_lock_version: i64,
        payload: MinutesPromptPreferences,
    ) -> Result<MinutesPromptPreferencesSnapshot, String> {
        payload.validate()?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        self.require_data_writable()?;
        if self.maintenance.load(Ordering::Acquire) {
            return Err("データ保守中のため議事録プロンプトを保存できません".into());
        }
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let current = load(&tx)?;
        if current.lock_version != expected_lock_version {
            return Err(
                "議事録プロンプト設定が変更されています。入力を確認して再読込してください".into(),
            );
        }
        if current.payload == payload {
            return Ok(current);
        }
        let version = expected_lock_version
            .checked_add(1)
            .filter(|v| (1..=MAX_VERSION).contains(v))
            .ok_or("議事録プロンプト設定の版番号が範囲外です")?;
        let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let hash = mon_core::hash::sha256_hex(json.as_bytes());
        tx.execute("INSERT INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,content_hash=excluded.content_hash,lock_version=excluded.lock_version,updated_at=excluded.updated_at", params![KEY,json,hash,version,now_ms()?]).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(MinutesPromptPreferencesSnapshot {
            id: KEY.into(),
            payload,
            lock_version: version,
            defaults: current.defaults,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_prompts_persist_reset_and_reject_conflicts_and_invalid_text() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let initial = storage.minutes_prompt_preferences().unwrap();
        assert_eq!(initial.payload, initial.defaults);
        let mut custom = initial.payload.clone();
        custom.extract_prompt = "表にまとめる。\n文章形式は自由。".into();
        let saved = storage
            .save_minutes_prompt_preferences(0, custom.clone())
            .unwrap();
        assert_eq!(saved.lock_version, 1);
        assert!(storage
            .save_minutes_prompt_preferences(0, custom.clone())
            .is_err());
        for bad_text in [
            " ".into(),
            "a\0b".into(),
            "あ".repeat(MAX_PROMPT_BYTES / 3 + 1),
        ] {
            let mut bad = custom.clone();
            bad.extract_prompt = bad_text;
            assert!(storage.save_minutes_prompt_preferences(1, bad).is_err());
        }
        let mut reset = custom.clone();
        reset.extract_prompt = initial.defaults.extract_prompt.clone();
        let saved = storage.save_minutes_prompt_preferences(1, reset).unwrap();
        assert_eq!(saved.payload, initial.defaults);
        drop(storage);
        let storage = Storage::open(root.path().into()).unwrap();
        assert_eq!(storage.minutes_prompt_preferences().unwrap(), saved);
        storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE app_settings SET value_json='{}' WHERE key=?1",
                [KEY],
            )
            .unwrap();
        assert!(storage.minutes_prompt_preferences().is_err());
    }

    #[test]
    fn settings_with_the_removed_merge_prompt_load_and_are_saved_without_it() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let json =
            r#"{"schemaVersion":1,"extractPrompt":"以前の作成用","mergePrompt":"以前の統合用"}"#;
        storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES(?1,?2,?3,3,0)",
                params![KEY, json, mon_core::hash::sha256_hex(json.as_bytes())],
            )
            .unwrap();
        let loaded = storage.minutes_prompt_preferences().unwrap();
        assert_eq!(loaded.lock_version, 3);
        assert_eq!(loaded.payload.extract_prompt, "以前の作成用");
        assert!(!serde_json::to_string(&loaded)
            .unwrap()
            .contains("mergePrompt"));
        let mut changed = loaded.payload;
        changed.extract_prompt = "新しい作成用".into();
        storage.save_minutes_prompt_preferences(3, changed).unwrap();
        let stored: String = storage
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT value_json FROM app_settings WHERE key=?1",
                [KEY],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            stored,
            r#"{"schemaVersion":1,"extractPrompt":"新しい作成用","citations":true}"#
        );
    }

    fn store(storage: &Storage, payload: serde_json::Value) {
        let json = payload.to_string();
        storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO app_settings(key,value_json,content_hash,lock_version,updated_at) VALUES(?1,?2,?3,2,0)",
                params![KEY, json, mon_core::hash::sha256_hex(json.as_bytes())],
            )
            .unwrap();
    }

    #[test]
    fn a_saved_copy_of_any_past_default_becomes_the_new_default_and_edits_stay() {
        use mon_core::job::minutes::{previous_default_creation_prompts, DEFAULT_CREATION_PROMPT};
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let initial = storage.minutes_prompt_preferences().unwrap();
        assert_eq!(initial.lock_version, 0);
        assert_eq!(initial.payload.extract_prompt, DEFAULT_CREATION_PROMPT);
        assert!(initial.payload.citations);

        for previous in previous_default_creation_prompts() {
            // 以前の版は統合用の指示文も保存した。
            store(
                &storage,
                serde_json::json!({"schemaVersion": 1, "extractPrompt": previous, "mergePrompt": "以前の統合用"}),
            );
            let loaded = storage.minutes_prompt_preferences().unwrap();
            assert_eq!(loaded.lock_version, 2);
            assert_eq!(loaded.payload, initial.payload, "{previous}");

            let edited = format!("{previous}\n表にしてください。");
            store(
                &storage,
                serde_json::json!({"schemaVersion": 1, "extractPrompt": edited, "citations": false}),
            );
            let loaded = storage.minutes_prompt_preferences().unwrap().payload;
            assert_eq!(loaded.extract_prompt, edited);
            assert!(!loaded.citations);
        }
    }

    #[test]
    fn the_citation_choice_is_saved_and_missing_values_read_as_on() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        store(
            &storage,
            serde_json::json!({"schemaVersion": 1, "extractPrompt": "以前の作成用"}),
        );
        let mut payload = storage.minutes_prompt_preferences().unwrap().payload;
        assert!(payload.citations);
        payload.citations = false;
        let saved = storage.save_minutes_prompt_preferences(2, payload).unwrap();
        assert_eq!(saved.lock_version, 3);
        assert!(
            !storage
                .minutes_prompt_preferences()
                .unwrap()
                .payload
                .citations
        );
    }

    #[test]
    fn frozen_prompts_compose_the_internal_instructions_and_accept_older_snapshots() {
        use mon_core::job::minutes::{merge_system_with, with_internal_instructions};
        let longest = "a".repeat(MAX_PROMPT_BYTES);
        for citations in [true, false] {
            let frozen = FrozenMinutesPrompts::compose(&longest, citations);
            assert_eq!(
                frozen.extract_prompt,
                with_internal_instructions(&longest, citations)
            );
            assert_eq!(
                frozen.merge_prompt,
                with_internal_instructions(&merge_system_with(&longest, citations), citations)
            );
            frozen.validate().unwrap();
        }
        // 内部の指示を後から付ける版は、作成用をそのまま固定する。
        let older = FrozenMinutesPrompts::compose_for_appended_instructions(&longest);
        assert_eq!(older.extract_prompt, longest);
        assert_eq!(older.merge_prompt, merge_system_with(&longest, true));
        older.validate().unwrap();
        assert!(
            FrozenMinutesPrompts::compose(&"a".repeat(MAX_PROMPT_BYTES + 4 * 1024), true)
                .validate()
                .is_err()
        );
        // 以前の版が固定した、利用者が編集した統合用の指示文はそのまま読み込める。
        let older = serde_json::json!({
            "schemaVersion": 1, "extractPrompt": "以前の作成用", "mergePrompt": "以前の統合用"
        });
        let restored: FrozenMinutesPrompts = serde_json::from_value(older.clone()).unwrap();
        restored.validate().unwrap();
        assert_eq!(serde_json::to_value(&restored).unwrap(), older);
    }
}
