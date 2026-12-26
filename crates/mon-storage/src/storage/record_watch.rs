//! 画面が定期的に読み直さなくて済むように、解析の状態を持つ表の変更を知らせる。
use super::Storage;

/// 解析の工程・ジョブと会議の状態を持つ表。
const RECORD_TABLES: [&str; 6] = [
    "processing_jobs",
    "analysis_flows",
    "post_analysis_intents",
    "meetings",
    "maintenance_operations",
    "meeting_audio_commits",
];

impl Storage {
    /// 解析の状態を持つ表の行が変わるたびに呼ぶ先を、起動時に1回だけ登録する。
    /// 書き込みの途中（接続のロックを持ったまま、確定前）に呼ぶため、通知先は合図を残すだけにし、
    /// 読み直す前に `settle_writes` を呼ぶ。
    pub fn watch_records(&self, notify: impl Fn() + Send + 'static) -> Result<(), String> {
        self.connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?
            .update_hook(Some(move |_, _: &str, table: &str, _| {
                if RECORD_TABLES.contains(&table) {
                    notify();
                }
            }))
            .map_err(|error| error.to_string())
    }

    /// 合図を出した書き込みが確定し、接続が解放されるまで待つ。
    pub fn settle_writes(&self) {
        drop(self.connection.lock());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ui_preferences::UiPreferences;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn record_changes_notify_but_reads_and_other_tables_do_not() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().join("data")).unwrap();
        let meeting = storage.create_meeting("記録").unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        storage
            .watch_records(move || {
                count.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        // 通知を受けた読み直しが次の通知を起こさないこと。
        storage.analysis_flow(&meeting.id).unwrap();
        storage.preparation_progress().unwrap();
        storage.pending_analysis_flows().unwrap();
        storage.ready_analysis_flows().unwrap();
        storage.notification_jobs(&[]).unwrap();
        let preferences: UiPreferences = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "theme": "dark", "colorTheme": "purple",
        }))
        .unwrap();
        storage.save_ui_preferences(0, preferences).unwrap();
        storage.settle_writes();
        assert_eq!(seen.load(Ordering::SeqCst), 0);
        storage
            .rename_meeting(&meeting.id, "変更後", meeting.lock_version)
            .unwrap();
        storage.settle_writes();
        assert!(seen.load(Ordering::SeqCst) > 0);
    }
}
