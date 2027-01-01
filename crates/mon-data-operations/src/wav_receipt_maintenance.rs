//! Background retirement of receipts left by recordings saved before they were
//! retired on completion, or whose retirement was cut short. It never delays
//! startup or new work: every conflicting request makes it let go, and a later
//! launch continues.
use crate::data_controller::DataController;
use crate::storage::Storage;
use mon_admission::Admission;
use std::collections::BTreeSet;

/// Retires the receipts of every idle meeting that is not recorded as done.
/// `report` receives a failure of one meeting; the others continue.
pub fn run(
    storage: &Storage,
    analysis: &Admission,
    data: &DataController,
    stopped: &dyn Fn() -> bool,
    report: &dyn Fn(&str),
) -> Result<u64, String> {
    let mut removed = 0;
    let meetings = storage.wav_receipt_meetings()?;
    let recorded = storage.retired_wav_receipt_meetings()?;
    // Deleted meetings drop out of the record.
    let mut retired: BTreeSet<String> = meetings
        .iter()
        .filter(|meeting| recorded.contains(*meeting))
        .cloned()
        .collect();
    for meeting in meetings
        .into_iter()
        .filter(|meeting| !recorded.contains(meeting))
    {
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
            Ok(result) => {
                removed += result.removed;
                if !result.deferred {
                    retired.insert(meeting);
                }
            }
            Err(error) => report(&error),
        }
    }
    // Written once per pass. Data operations, open confirmations and exit keep
    // the database as it is; the next launch examines these meetings again.
    if retired != recorded && !data.holds_files() && !storage.data_write_blocked() {
        if let Some(_admission) = analysis.try_begin_scoped_notice_storage(None)? {
            if let Err(error) = storage.record_retired_wav_receipt_meetings(retired) {
                report(&error);
            }
        }
    }
    Ok(removed)
}
