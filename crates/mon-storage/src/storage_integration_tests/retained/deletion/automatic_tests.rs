use super::*;
use crate::analysis_worker::data_maintenance::DataMaintenanceLease;
use std::cell::Cell;

fn lease() -> DataMaintenanceLease {
    crate::analysis_worker::AnalysisController::default()
        .begin_data_maintenance(false, false, &crate::storage::test_support::never_cancelled)
        .unwrap()
}

#[test]
fn automatic_audio_cleanup_cancels_unstarted_and_finishes_fixed_scope_only() {
    for started in [false, true] {
        let f = super::super::audio::tests::Fixture::new();
        let lease = lease();
        let mut p = super::super::audio::operations::Prepared::fresh(
            &f.storage,
            &f.meeting,
            &lease,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        let preview = p.preview();
        let stop = Cell::new(false);
        let stop_phase = if started {
            "deleting_audio_files"
        } else {
            "audio_delete_scope_fixed"
        };
        assert!(p
            .execute(
                &f.storage,
                &lease,
                &preview.confirmation_id,
                false,
                &|| stop.get(),
                &|phase| if phase == stop_phase {
                    stop.set(true)
                }
            )
            .is_err());
        assert!(audio(
            &f.storage,
            &lease,
            &preview.operation_id,
            &crate::storage::test_support::never_cancelled
        )
        .unwrap());
        assert_eq!(f.path.exists(), !started);
        assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
        assert!(super::super::audio::operations::listing(&f.storage)
            .unwrap()
            .items
            .is_empty());
    }
}

#[test]
fn automatic_model_cleanup_cancels_unstarted_and_finishes_fixed_scope_only() {
    for started in [false, true] {
        let f = super::super::models::tests::Fixture::new();
        let lease = crate::analysis_worker::AnalysisController::default()
            .begin_model_deletion(false, false, &|| false)
            .unwrap();
        let mut p = super::super::models::operations::Prepared::fresh(
            &f.storage,
            &f.root,
            &f.package,
            &f.review,
            &lease,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        let preview = p.preview();
        let stop = Cell::new(false);
        let stop_phase = if started {
            "deleting_model_files"
        } else {
            "model_delete_scope_fixed"
        };
        assert!(p
            .execute(
                &f.storage,
                &lease,
                &preview.confirmation_id,
                false,
                &|| stop.get(),
                &|phase| if phase == stop_phase {
                    stop.set(true)
                }
            )
            .is_err());
        assert!(
            model(&f.storage, &f.root, &lease, &preview.operation_id, &|| {
                false
            })
            .unwrap()
        );
        assert_eq!(f.path("cli").exists(), !started);
        assert!(!f.storage.list_meetings().unwrap().is_empty());
        assert!(
            super::super::models::operations::listing(&f.storage, &f.root)
                .unwrap()
                .items
                .is_empty()
        );
    }
}
#[test]
fn automatic_cleanup_never_creates_or_extends_consent() {
    for phase in [
        "review",
        "reconfirmation",
        "database_reconfirmation",
        "restored_unavailable",
        "retained",
        "unexpected",
    ] {
        assert_eq!(action(true, phase, true, true), Action::Preserve);
    }
    for phase in [
        "files",
        "database_files",
        "database",
        "availability",
        "awaiting_ack",
    ] {
        assert_eq!(action(true, phase, true, false), Action::Finish);
        assert_eq!(action(true, phase, false, false), Action::Preserve);
        assert_eq!(action(false, phase, true, true), Action::Preserve);
    }
    assert_eq!(action(true, "not_started", true, true), Action::Keep);
    assert_eq!(action(true, "not_started", true, false), Action::Preserve);
}
