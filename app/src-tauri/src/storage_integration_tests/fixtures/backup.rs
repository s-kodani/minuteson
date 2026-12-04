//! Desktop-hosted backup deletion fixtures (need AnalysisController admission).

use crate::analysis_worker::AnalysisController;
use crate::storage::{test_support, Storage};
use mon_storage::test_support::{backup_fixture_meeting, delete_meeting_audio_with_admission};

pub fn delete_meeting_audio_for_test(storage: &Storage, meeting: &str) -> String {
    let lease = AnalysisController::default()
        .begin_data_maintenance(false, false, &test_support::never_cancelled)
        .unwrap();
    delete_meeting_audio_with_admission(storage, meeting, &lease).unwrap()
}

pub fn deleted_current_meeting_for_test(storage: &Storage, operation: &str) -> String {
    let meeting = backup_fixture_meeting(storage, operation);
    delete_meeting_audio_for_test(storage, &meeting);
    meeting
}
