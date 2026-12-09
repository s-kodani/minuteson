//! 会議のタグ。付いている会議が0件になったタグは、同じトランザクションで消す。
//!
//! 名前の検査と正規化の正本はここ。画面は同じ規則で入力を案内するだけで、
//! 保存の前に必ずこの検査を通る。
use super::{meeting_access, now_ms, Storage};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use std::collections::BTreeMap;

pub const MAX_NAME_CHARS: usize = 20;
pub const MAX_TAGS_PER_MEETING: usize = 20;
pub const MAX_TAGS_TOTAL: usize = 500;
const MAX_KEY_CHARS: usize = 400;

/// 検査済みのタグ名。`key` は同じタグかどうかの判定に使い、`name` は表示の綴り。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedName {
    pub key: String,
    pub name: String,
}

/// 前後の空白を取り除いて1〜20文字（コードポイント）。制御文字は不可。
/// 全角・半角や大文字・小文字だけが違う名前は、同じ `key`（NFKC → 小文字）になる。
pub fn check_name(raw: &str) -> Result<CheckedName, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("タグ名を入力してください".into());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "タグ名は{MAX_NAME_CHARS}文字以内で入力してください"
        ));
    }
    if name.chars().any(char::is_control) {
        return Err("タグ名に使えない文字が含まれています".into());
    }
    let key = icu_normalizer::ComposingNormalizer::new_nfkc()
        .normalize(name)
        .to_lowercase();
    let key = key.trim();
    if key.is_empty() || key.chars().count() > MAX_KEY_CHARS || key.chars().any(char::is_control) {
        return Err("タグ名に使えない文字が含まれています".into());
    }
    Ok(CheckedName {
        key: key.to_owned(),
        name: name.to_owned(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagCount {
    pub name: String,
    pub count: u32,
}

/// 一覧と詳細へ渡すタグ。並びはどちらも正規化した名前の文字コード順。画面は受け取ったあとで日本語の辞書に近い順へ並べ直す（app/src/meeting-tags-state.ts の `compareTagNames`）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingTags {
    pub by_meeting: BTreeMap<String, Vec<String>>,
    pub registry: Vec<TagCount>,
}

pub(super) fn exists(db: &Connection) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='meeting_tags')",
        [],
        |row| row.get(0),
    )
    .map_err(|error| error.to_string())
}

pub(super) fn snapshot(db: &Connection) -> Result<MeetingTags, String> {
    let mut result = MeetingTags::default();
    let mut statement = db
        .prepare(
            "SELECT l.meeting_id, t.name FROM meeting_tags l
             JOIN tags t ON t.tag_key = l.tag_key ORDER BY l.meeting_id, t.tag_key",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (meeting, name) = row.map_err(|error| error.to_string())?;
        result.by_meeting.entry(meeting).or_default().push(name);
    }
    let mut statement = db
        .prepare(
            "SELECT t.name, COUNT(*) FROM tags t
             JOIN meeting_tags l ON l.tag_key = t.tag_key GROUP BY t.tag_key ORDER BY t.tag_key",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok(TagCount {
                name: row.get(0)?,
                count: row.get(1)?,
            })
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        result
            .registry
            .push(row.map_err(|error| error.to_string())?);
    }
    Ok(result)
}

/// 付いている会議が0件のタグを消す。付け外し・会議の削除・復元の戻しの後に同じトランザクションで呼ぶ。
pub(super) fn purge_unused(db: &Connection) -> Result<usize, String> {
    db.execute(
        "DELETE FROM tags WHERE NOT EXISTS (SELECT 1 FROM meeting_tags l WHERE l.tag_key = tags.tag_key)",
        [],
    )
    .map_err(|error| error.to_string())
}

/// タグを会議に付ける。登録のないタグは作り、同じタグが既にあれば既存の綴りを使う。
/// 上限を超えるときは、理由を返して何も変えない。
fn attach(tx: &Connection, meeting: &str, checked: &CheckedName, now: i64) -> Result<(), String> {
    let linked: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM meeting_tags WHERE meeting_id=?1 AND tag_key=?2)",
            params![meeting, checked.key],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if linked {
        return Ok(());
    }
    let on_meeting: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM meeting_tags WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if on_meeting >= MAX_TAGS_PER_MEETING as i64 {
        return Err(format!(
            "1つの会議に付けられるタグは{MAX_TAGS_PER_MEETING}個までです"
        ));
    }
    let known: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tags WHERE tag_key=?1)",
            [&checked.key],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if !known {
        let total: i64 = tx
            .query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if total >= MAX_TAGS_TOTAL as i64 {
            return Err(format!(
                "登録できるタグは{MAX_TAGS_TOTAL}種類までです。使っていないタグを外してから追加してください"
            ));
        }
        tx.execute(
            "INSERT INTO tags(tag_key,name,created_at) VALUES(?1,?2,?3)",
            params![checked.key, checked.name, now],
        )
        .map_err(|error| error.to_string())?;
    }
    tx.execute(
        "INSERT INTO meeting_tags(meeting_id,tag_key,created_at) VALUES(?1,?2,?3)",
        params![meeting, checked.key, now],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

/// バックアップの会議が持つタグ名を検査する（形式・件数）。
pub(super) fn verify_names(names: &[String]) -> Result<(), String> {
    if names.len() > MAX_TAGS_PER_MEETING {
        return Err(format!(
            "バックアップの会議のタグが{MAX_TAGS_PER_MEETING}個を超えています"
        ));
    }
    let mut keys = std::collections::BTreeSet::new();
    for name in names {
        let checked =
            check_name(name).map_err(|error| format!("バックアップのタグが不正です: {error}"))?;
        if checked.name != *name || !keys.insert(checked.key) {
            return Err("バックアップのタグが重複または未整形です".into());
        }
    }
    Ok(())
}

/// 復元する会議にタグを付ける。上限を超えるときは復元の全体を戻す。
pub(super) fn restore(tx: &Transaction<'_>, meeting: &str, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let now = now_ms()?;
    for name in names {
        attach(tx, meeting, &check_name(name)?, now)?;
    }
    Ok(())
}

/// バックアップへ書き出す会議ごとのタグ名（名前順）。旧形式のDBの画像にはタグの表がなく、空になる。
pub(super) fn names_of(db: &Connection, meeting: &str) -> Result<Vec<String>, String> {
    if !exists(db)? {
        return Ok(Vec::new());
    }
    let mut statement = db
        .prepare(
            "SELECT t.name FROM meeting_tags l JOIN tags t ON t.tag_key=l.tag_key
             WHERE l.meeting_id=?1 ORDER BY t.tag_key",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([meeting], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

impl Storage {
    pub fn list_meeting_tags(&self) -> Result<MeetingTags, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        snapshot(&db)
    }

    /// 会議にタグを付ける。何度呼んでも同じ結果になり、更新後のタグを返す。
    pub fn add_meeting_tag(&self, meeting_id: &str, name: &str) -> Result<MeetingTags, String> {
        let checked = check_name(name)?;
        self.change_meeting_tags(meeting_id, |tx, now| attach(tx, meeting_id, &checked, now))
    }

    /// 会議からタグを外す。付いていなくても成功し、更新後のタグを返す。
    pub fn remove_meeting_tag(&self, meeting_id: &str, name: &str) -> Result<MeetingTags, String> {
        let checked = check_name(name)?;
        self.change_meeting_tags(meeting_id, |tx, _| {
            tx.execute(
                "DELETE FROM meeting_tags WHERE meeting_id=?1 AND tag_key=?2",
                params![meeting_id, checked.key],
            )
            .map_err(|error| error.to_string())?;
            purge_unused(tx)?;
            Ok(())
        })
    }

    fn change_meeting_tags(
        &self,
        meeting_id: &str,
        change: impl FnOnce(&Transaction<'_>, i64) -> Result<(), String>,
    ) -> Result<MeetingTags, String> {
        let now = now_ms()?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        self.require_data_writable()?;
        if meeting_access::reserved(&db, meeting_id)? {
            return Err("この会議は削除の確認・処理中です".into());
        }
        let found: Option<i64> = db
            .query_row("SELECT 1 FROM meetings WHERE id=?1", [meeting_id], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|error| error.to_string())?;
        if found.is_none() {
            return Err("会議が見つかりません".into());
        }
        let tx = Transaction::new_unchecked(&db, TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        change(&tx, now)?;
        let result = snapshot(&tx)?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage_with(count: usize) -> (tempfile::TempDir, Storage, Vec<String>) {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let ids = (0..count)
            .map(|index| storage.create_meeting(&format!("会議{index}")).unwrap().id)
            .collect();
        (root, storage, ids)
    }
    fn rows(storage: &Storage, table: &str) -> i64 {
        storage
            .connection
            .lock()
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[test]
    fn names_are_trimmed_limited_and_matched_across_width_and_case() {
        let key = |name: &str| check_name(name).unwrap().key;
        assert_eq!(check_name("　 定例 \t").unwrap().name, "定例");
        assert_eq!(key("QBR"), key("ｑｂｒ"));
        assert_eq!(key("Ａｌｐｈａ"), key("alpha"));
        assert_eq!(key("ﾃｽﾄ"), key("テスト"));
        assert_eq!(key("①"), key("1"));
        assert_ne!(key("定例"), key("定例会"));
        let twenty = "あ".repeat(20);
        assert_eq!(check_name(&twenty).unwrap().name, twenty);
        assert!(check_name(&"あ".repeat(21))
            .unwrap_err()
            .contains("20文字以内"));
        // 絵文字などの追加面の文字も、バイト数ではなく1文字と数える。
        assert!(check_name(&"😀".repeat(20)).is_ok());
        assert!(check_name(&"😀".repeat(21)).is_err());
        for bad in ["", "   ", "　", "a\nb", "tab\there", "nul\0"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        // 正規化で大きく伸びる文字（1文字が18文字になる）でも、キーは保存の上限に収まる。
        assert_eq!(key(&"ﷺ".repeat(20)).chars().count(), 360);
    }

    #[test]
    fn attaching_reuses_the_existing_spelling_and_is_idempotent() {
        let (_root, storage, ids) = storage_with(2);
        storage.add_meeting_tag(&ids[0], "QBR").unwrap();
        storage.add_meeting_tag(&ids[0], "QBR").unwrap();
        let snapshot = storage.add_meeting_tag(&ids[1], " ｑｂｒ ").unwrap();
        assert_eq!(rows(&storage, "tags"), 1);
        assert_eq!(snapshot.by_meeting[&ids[1]], ["QBR"]);
        assert_eq!(
            snapshot.registry,
            [TagCount {
                name: "QBR".into(),
                count: 2
            }]
        );
        assert!(storage.add_meeting_tag(&ids[0], "").is_err());
        assert!(storage
            .add_meeting_tag("unknown", "x")
            .unwrap_err()
            .contains("見つかりません"));
    }

    #[test]
    fn tags_are_listed_by_name_and_unused_ones_disappear_without_orphans() {
        let (_root, storage, ids) = storage_with(2);
        for (meeting, name) in [(0, "経営"), (0, "ａ会議"), (1, "経営"), (1, "Beta")] {
            storage.add_meeting_tag(&ids[meeting], name).unwrap();
        }
        let snapshot = storage.list_meeting_tags().unwrap();
        let names: Vec<_> = snapshot
            .registry
            .iter()
            .map(|tag| tag.name.as_str())
            .collect();
        assert_eq!(names, ["ａ会議", "Beta", "経営"]);
        assert_eq!(snapshot.by_meeting[&ids[0]].len(), 2);
        // 付いている会議が0件になったタグは、同じトランザクションで消える。
        storage.remove_meeting_tag(&ids[1], "ＢＥＴＡ").unwrap();
        assert_eq!(rows(&storage, "tags"), 2);
        storage.remove_meeting_tag(&ids[0], "経営").unwrap();
        assert_eq!(rows(&storage, "tags"), 2);
        let snapshot = storage.remove_meeting_tag(&ids[1], "経営").unwrap();
        assert_eq!(snapshot.registry.len(), 1);
        assert_eq!(rows(&storage, "tags"), 1);
        storage.remove_meeting_tag(&ids[1], "経営").unwrap();
        storage.remove_meeting_tag(&ids[0], "ａ会議").unwrap();
        assert_eq!(
            (rows(&storage, "tags"), rows(&storage, "meeting_tags")),
            (0, 0)
        );
        assert_eq!(storage.list_meeting_tags().unwrap(), MeetingTags::default());
    }

    #[test]
    fn limits_explain_themselves_and_leave_everything_unchanged() {
        let (_root, storage, ids) = storage_with(1);
        for index in 0..MAX_TAGS_PER_MEETING {
            storage
                .add_meeting_tag(&ids[0], &format!("タグ{index}"))
                .unwrap();
        }
        let error = storage.add_meeting_tag(&ids[0], "あふれる").unwrap_err();
        assert!(error.contains("20個まで"), "{error}");
        assert_eq!(rows(&storage, "tags"), 20);
        // 既に付いているタグを付け直すのは、上限に達していても成功する。
        storage.add_meeting_tag(&ids[0], "タグ3").unwrap();

        let (_other_root, other, meetings) =
            storage_with(MAX_TAGS_TOTAL / MAX_TAGS_PER_MEETING + 1);
        for index in 0..MAX_TAGS_TOTAL {
            other
                .add_meeting_tag(
                    &meetings[index / MAX_TAGS_PER_MEETING],
                    &format!("全体{index}"),
                )
                .unwrap();
        }
        let error = other
            .add_meeting_tag(&meetings[MAX_TAGS_TOTAL / MAX_TAGS_PER_MEETING], "501番目")
            .unwrap_err();
        assert!(error.contains("500種類まで"), "{error}");
        assert_eq!(rows(&other, "tags"), MAX_TAGS_TOTAL as i64);
        // 使っていないタグを外せば、また登録できる。
        other.remove_meeting_tag(&meetings[0], "全体0").unwrap();
        other
            .add_meeting_tag(&meetings[MAX_TAGS_TOTAL / MAX_TAGS_PER_MEETING], "501番目")
            .unwrap();
    }

    #[test]
    fn read_only_storage_and_unsafe_database_rows_are_refused() {
        let (_root, storage, ids) = storage_with(1);
        storage.add_meeting_tag(&ids[0], "x").unwrap();
        let db = storage.connection.lock().unwrap();
        // 保存の制約は、検査を迂回した値も拒否する。
        assert!(db
            .execute(
                "INSERT INTO tags(tag_key,name,created_at) VALUES('k',?1,0)",
                [&"あ".repeat(21)]
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO tags(tag_key,name,created_at) VALUES('','n',0)",
                []
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO meeting_tags(meeting_id,tag_key,created_at) VALUES(?1,'missing',0)",
                [&ids[0]]
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO meeting_tags(meeting_id,tag_key,created_at) VALUES('missing','x',0)",
                []
            )
            .is_err());
    }
}
