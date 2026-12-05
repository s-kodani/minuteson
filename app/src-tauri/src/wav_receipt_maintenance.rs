//! Background retirement of receipts left by recordings saved before they were
//! retired on completion, or whose retirement was cut short. It never delays
//! startup or new work: every conflicting request makes it let go, and a later
//! launch continues.
use crate::analysis_worker::AnalysisController;
use crate::data_controller::DataController;
use crate::storage::Storage;
use tauri::{AppHandle, Manager};

pub(crate) fn run(
    storage: &Storage,
    analysis: &AnalysisController,
    data: &DataController,
    stopped: &impl Fn() -> bool,
) -> Result<u64, String> {
    let mut removed = 0;
    for meeting in storage.wav_receipt_meetings()? {
        // An open data confirmation fixes the files it showed. Leave them all.
        if stopped() || data.holds_files() || storage.data_write_blocked() {
            break;
        }
        // Refused while backup, restore, movement, this meeting's deletion,
        // restart or exit owns the files. Recording and inference continue.
        let Some(admission) = analysis.try_begin_housekeeping(&meeting)? else {
            continue;
        };
        let yield_now = || {
            stopped()
                || admission.validate_active().is_err()
                || analysis.notice_storage_paused(Some(&meeting))
                || data.holds_files()
        };
        match storage.retire_idle_wav_receipts(&meeting, &yield_now) {
            Ok(result) => removed += result.removed,
            Err(error) => crate::internal_logs::report_error("wav_receipts", &error),
        }
    }
    Ok(removed)
}

/// Call on the startup worker after the application is ready for work.
pub(crate) fn run_after_startup(app: &AppHandle) {
    if let Err(error) = run(
        &app.state::<Storage>(),
        &app.state::<AnalysisController>(),
        &app.state::<DataController>(),
        &|| false,
    ) {
        crate::internal_logs::report_error("wav_receipts", &error);
    }
}
