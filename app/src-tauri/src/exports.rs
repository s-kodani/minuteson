pub(crate) mod commands;

pub(crate) use mon_native::publication::Destination;

use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Default)]
pub(crate) struct ExportController(Arc<AtomicBool>);
pub(crate) struct ExportLease(Arc<AtomicBool>);
impl Drop for ExportLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
impl ExportController {
    pub(crate) fn begin(&self) -> Result<ExportLease, String> {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "書き出し操作が進行中です")?;
        Ok(ExportLease(self.0.clone()))
    }
    pub(crate) fn active(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
pub(crate) async fn save_dialog(
    window: &tauri::WebviewWindow,
    filename: String,
) -> Result<Option<PathBuf>, String> {
    crate::platform_dialog::save(window, filename, "議事録をMarkdownで保存", "md").await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_excludes_double_export_and_releases_on_failure() {
        let c = ExportController::default();
        let lease = c.begin().unwrap();
        assert!(c.active());
        assert!(c.begin().is_err());
        drop(lease);
        assert!(!c.active());
        assert!(c.begin().is_ok());
    }
}
