use mon_admission::{data_maintenance::DataMaintenanceLease, Admission};
use mon_storage::storage::deletion::{
    audio::operations as audio_operations,
    automatic::{audio, model},
    models::operations as model_operations,
};
use mon_storage::test_support::{
    audio_deletion::Fixture as AudioFixture, model_deletion::Fixture as ModelFixture,
};
use std::cell::Cell;

fn lease() -> DataMaintenanceLease {
    Admission::default()
        .begin_data_maintenance(
            false,
            false,
            &mon_storage::storage::test_support::never_cancelled,
        )
        .unwrap()
}

#[test]
fn automatic_audio_cleanup_cancels_unstarted_and_finishes_fixed_scope_only() {
    for started in [false, true] {
        let f = AudioFixture::new();
        let lease = lease();
        let mut p = audio_operations::Prepared::fresh(
            &f.storage,
            &f.meeting,
            &lease,
            &mon_storage::storage::test_support::never_cancelled,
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
            &mon_storage::storage::test_support::never_cancelled
        )
        .unwrap());
        assert_eq!(f.path.exists(), !started);
        assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
        assert!(audio_operations::listing(&f.storage)
            .unwrap()
            .items
            .is_empty());
    }
}

#[test]
fn automatic_model_cleanup_cancels_unstarted_and_finishes_fixed_scope_only() {
    for started in [false, true] {
        let f = ModelFixture::new();
        let lease = Admission::default()
            .begin_model_deletion(false, false, &|| false)
            .unwrap();
        let mut p = model_operations::Prepared::fresh(
            &f.storage,
            &f.root,
            &f.package,
            &f.review,
            &lease,
            &mon_storage::storage::test_support::never_cancelled,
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
        assert!(model_operations::listing(&f.storage, &f.root)
            .unwrap()
            .items
            .is_empty());
    }
}

use mon_storage::storage::deletion::operations::listing;
use mon_storage::test_support::meeting_deletion::Fixture;

#[test]
fn automatic_cleanup_requires_active_admission_and_honors_cancellation() {
    let f = Fixture::new();
    let p = f.pending();
    assert!(mon_storage::storage::deletion::automatic::meeting(
        &f.storage,
        &lease(),
        &p.preview().operation_id,
        &|| true
    )
    .is_err());
    let analysis = mon_admission::Admission::default();
    let invalid = analysis
        .begin_data_maintenance(
            false,
            false,
            &mon_storage::storage::test_support::never_cancelled,
        )
        .unwrap();
    analysis.begin_exit().unwrap();
    assert!(mon_storage::storage::deletion::automatic::meeting(
        &f.storage,
        &invalid,
        &p.preview().operation_id,
        &mon_storage::storage::test_support::never_cancelled
    )
    .is_err());
    assert!(f.audio.exists());
    assert_eq!(listing(&f.storage).unwrap().items.len(), 1);
    f.unaffected();
}
#[test]
fn deletion_actual_lease_cancellation_stops_even_when_caller_check_ignores_it() {
    let f = Fixture::new();
    let mut p = f.prepared();
    let id = p.preview().confirmation_id.clone();
    let analysis = mon_admission::Admission::default();
    let lease = analysis
        .begin_data_maintenance(
            false,
            false,
            &mon_storage::storage::test_support::never_cancelled,
        )
        .unwrap();
    assert!(p
        .execute(
            &f.storage,
            &lease,
            &id,
            false,
            &mon_storage::storage::test_support::never_cancelled,
            &|phase| if phase == "delete_scope_fixed" {
                analysis.begin_exit().unwrap()
            }
        )
        .is_err());
    assert!(p.preview().pending && p.preview().keep_allowed);
    assert_eq!(p.preview().phase, "not_started");
    assert!(f.audio.exists());
    assert!(lease.validate_active().is_err());
    assert!(analysis.begin_export().is_err());
    f.unaffected();
}
