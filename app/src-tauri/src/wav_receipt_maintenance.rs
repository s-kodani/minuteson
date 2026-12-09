//! Desktop connection to the background retirement of recording receipts. The
//! retirement itself is `mon-data-operations`.
use crate::analysis_worker::AnalysisController;
use crate::data_controller::DataController;
use crate::storage::Storage;
use tauri::{AppHandle, Manager};

/// Call on the startup worker after the application is ready for work.
pub(crate) fn run_after_startup(app: &AppHandle) {
    let report = |error: &str| crate::internal_logs::report_error("wav_receipts", error);
    if let Err(error) = mon_data_operations::wav_receipt_maintenance::run(
        &app.state::<Storage>(),
        &app.state::<AnalysisController>(),
        &app.state::<DataController>(),
        &|| false,
        &report,
    ) {
        report(&error);
    }
}
