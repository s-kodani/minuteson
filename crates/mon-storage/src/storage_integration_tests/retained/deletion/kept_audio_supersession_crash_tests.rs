//! Actual SIGKILL before/after the kept-history and FK-detachment transaction.
use super::*;
use crate::analysis_worker::AnalysisController;
use std::os::unix::process::ExitStatusExt;

#[cfg(feature = "test-support")]
#[ignore = "child only; private kept-history fixture supplied by parent"]
pub(in crate::storage) fn kept_audio_supersession_checkpoint_child() {
    let base = PathBuf::from(std::env::var_os("MON_KEPT_AUDIO_CRASH_BASE").unwrap());
    let phase = std::env::var("MON_KEPT_AUDIO_CRASH_PHASE").unwrap();
    let f = Kept::at(tempfile::tempdir_in(&base).unwrap(), true);
    let lease = AnalysisController::default()
        .begin_data_maintenance(false, false, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let mut receipt = f.begin();
    let full = receipt.confirmed().operation().to_owned();
    completion::run_observed(
        &f.storage,
        &mut receipt,
        &crate::storage::test_support::never_cancelled,
        &|point| {
            if point == phase {
                lease.validate_active().unwrap();
                let data = serde_json::to_vec(&(
                    f.storage.root(),
                    &full,
                    &f.meeting,
                    &f.other,
                    &f.operation,
                    &f.originals,
                ))
                .unwrap();
                std::fs::write(base.join("ready.tmp"), data).unwrap();
                std::fs::rename(base.join("ready.tmp"), base.join("ready.json")).unwrap();
                loop {
                    std::thread::park();
                }
            }
        },
    )
    .unwrap();
    panic!("kept-audio checkpoint not reached");
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn kept_audio_supersession_sigkill_on_both_sides_of_rows_commit_preserves_consent_and_resumes(
) {
    for phase in ["beforeRowsCommit", "rowsCommitted"] {
        let base = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "storage_integration_tests::hosted_admission::storage_integration_tests_retained_deletion_kept_audio_supersession_crash_tests::kept_audio_supersession_checkpoint_child", "--ignored", "--nocapture"])
            .env("MON_KEPT_AUDIO_CRASH_BASE", base.path())
            .env("MON_KEPT_AUDIO_CRASH_PHASE", phase)
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::inherit())
            .spawn().unwrap();
        let ready = base.path().join("ready.json");
        let start = std::time::Instant::now();
        while !ready.exists() {
            if child.try_wait().unwrap().is_some()
                || start.elapsed() > std::time::Duration::from_secs(60)
            {
                let _ = child.kill();
                let _ = child.wait();
                panic!("kept-audio checkpoint not reached: {phase}");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child.kill().unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        let (root, full, meeting, other, kept, originals): (
            PathBuf,
            String,
            String,
            String,
            String,
            Vec<(String, String, String)>,
        ) = serde_json::from_slice(&std::fs::read(&ready).unwrap()).unwrap();
        let storage = Storage::open(root.clone()).unwrap();
        // Before the row transaction commits only this meeting is reserved.
        // Detached history still needs the whole-store recovery/restart fence.
        assert_eq!(storage.data_write_blocked(), phase == "rowsCommitted");
        assert!(storage.require_global_data_writable().is_err());
        assert!(storage.begin_meeting_work(&meeting, "job", None).is_err());
        assert_eq!(
            storage.begin_meeting_work(&other, "job", None).is_ok(),
            phase == "beforeRowsCommit"
        );
        assert_eq!(
            storage.get_meeting(&meeting).unwrap().is_none(),
            phase == "rowsCommitted"
        );
        {
            let db = storage.connection.lock().unwrap();
            for (id, row, paths) in &originals {
                assert_eq!(original(&db, id), *row);
                assert_eq!(path_records(&db, id), *paths);
                let fk: Option<String> = db
                    .query_row(
                        "SELECT meeting_id FROM maintenance_operations WHERE id=?1",
                        [id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    fk.as_deref(),
                    if phase == "rowsCommitted" {
                        None
                    } else {
                        Some(meeting.as_str())
                    }
                );
            }
            assert_eq!(startup::reason(&db, &kept).unwrap(), None);
        }
        let lease = AnalysisController::default()
            .begin_deletion_maintenance(
                &storage,
                &full,
                false,
                false,
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
        let mut pending = operations::Prepared::pending(
            &storage,
            &full,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        assert!(
            pending
                .execute(
                    &storage,
                    &lease,
                    &pending.preview().confirmation_id,
                    false,
                    &crate::storage::test_support::never_cancelled,
                    &|_| {}
                )
                .unwrap()
                .deleted
        );
        drop(lease);
        drop(storage);
        let storage = Storage::open(root).unwrap();
        assert!(!storage.data_write_blocked());
        assert!(storage.get_meeting(&meeting).unwrap().is_none());
        assert!(storage.get_meeting(&other).unwrap().is_some());
        let db = storage.connection.lock().unwrap();
        for (id, row, paths) in &originals {
            assert_eq!(original(&db, id), *row);
            assert_eq!(path_records(&db, id), *paths);
        }
        inspect_kept(
            &db,
            &storage.managed_anchor,
            &kept,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        assert!(
            audio::intent::read(&db, &kept, &crate::storage::test_support::never_cancelled)
                .is_err()
        );
    }
}
