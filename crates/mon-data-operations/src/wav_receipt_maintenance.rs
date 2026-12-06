//! Background retirement of receipts left by recordings saved before they were
//! retired on completion, or whose retirement was cut short. It never delays
//! startup or new work: every conflicting request makes it let go, and a later
//! launch continues.
use crate::data_controller::DataController;
use crate::storage::Storage;
use mon_admission::Admission;

/// Retires the receipts of every idle meeting. `report` receives a failure of
/// one meeting; the others continue.
pub fn run(
    storage: &Storage,
    analysis: &Admission,
    data: &DataController,
    stopped: &impl Fn() -> bool,
    report: &impl Fn(&str),
) -> Result<u64, String> {
    let mut removed = 0;
    for meeting in storage.wav_receipt_meetings()? {
        // An open data confirmation fixes the files it showed. Leave them all.
        if stopped() || data.holds_files() || storage.data_write_blocked() {
            break;
        }
        // Refused while a data operation, this meeting's deletion, restart or
        // exit owns the files. Recording and inference continue.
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
            Err(error) => report(&error),
        }
    }
    Ok(removed)
}
