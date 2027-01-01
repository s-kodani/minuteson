use super::*;
use crate::platform_dialog::{self, BACKUP_EXTENSION};

pub(super) async fn select(window: &WebviewWindow, kind: Kind) -> Result<Option<PathBuf>, String> {
    if kind == Kind::Backup {
        let filename = format!(
            "MON-{}.{BACKUP_EXTENSION}",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        return platform_dialog::save(window, filename, "バックアップを作成", BACKUP_EXTENSION)
            .await;
    }
    platform_dialog::open_backup(window).await
}
