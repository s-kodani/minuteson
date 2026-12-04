//! Installs the process-wide factory so storage tests borrow the real controller.
use crate::analysis_worker::AnalysisController;
use mon_core::operation::MaintenanceAdmission;
use mon_storage::storage::Storage;
use mon_storage::test_support::admission::LiveController;

fn open_real() -> Box<dyn LiveController + Send> {
    Box::new(AnalysisController::default())
}

pub fn install() {
    mon_storage::test_support::admission::install(open_real);
    #[cfg(all(test, target_os = "macos"))]
    mon_storage::storage::deletion::relocation::receiver::install_synthetic_copy_inspector(
        inspect_synthetic_copy,
    );
}

impl LiveController for AnalysisController {
    fn open_data_maintenance(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(AnalysisController::begin_data_maintenance(
            self,
            recording_active,
            import_blocked,
            &|| cancelled(),
        )?))
    }

    fn open_audio_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(
            AnalysisController::begin_audio_deletion_maintenance(
                self,
                storage,
                operation,
                recording_active,
                import_blocked,
                &|| cancelled(),
            )?,
        ))
    }

    fn open_model_deletion(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(AnalysisController::begin_model_deletion(
            self,
            recording_active,
            import_blocked,
            &|| cancelled(),
        )?))
    }

    fn open_model_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(
            AnalysisController::begin_model_deletion_maintenance(
                self,
                storage,
                operation,
                recording_active,
                import_blocked,
                &|| cancelled(),
            )?,
        ))
    }

    fn open_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(AnalysisController::begin_deletion_maintenance(
            self,
            storage,
            operation,
            recording_active,
            import_blocked,
            &|| cancelled(),
        )?))
    }

    fn open_exit(&self) -> Result<(), String> {
        AnalysisController::begin_exit(self)
    }

    fn open_abort_shutdown(&self) {
        AnalysisController::abort_shutdown(self);
    }

    fn open_export(&self) -> Result<Box<dyn Send>, String> {
        Ok(Box::new(AnalysisController::begin_export(self)?))
    }

    fn open_require_storage_restart(&self) {
        AnalysisController::require_storage_restart(self);
    }
}

#[cfg(all(test, target_os = "macos"))]
fn inspect_synthetic_copy(
    storage: &Storage,
) -> mon_storage::storage::deletion::relocation::receiver::Report {
    use crate::bootstrap::Bootstrap;
    use std::os::unix::fs::DirBuilderExt;
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let config = base.join("config");
    let app_data = base.join("app-data");
    let initial = Bootstrap::open(&config, &app_data).unwrap();
    let seed = crate::storage::Storage::open(initial.root().to_owned()).unwrap();
    initial.initialize_for_test(&seed).unwrap();
    drop(seed);
    drop(initial);
    crate::bootstrap::set_test_root(&config, &app_data, storage.root());
    let bootstrap = Bootstrap::open(&config, &app_data).unwrap();
    bootstrap.initialize_for_test(storage).unwrap();
    let target = base.join("copy");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&target)
        .unwrap();
    let snapshot = storage
        .prepare_relocation_snapshot(&crate::storage::test_support::never_cancelled)
        .unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    bootstrap
        .begin_move(
            &operation,
            &uuid::Uuid::new_v4().to_string(),
            &target,
            snapshot.manifest_hash(),
            0,
        )
        .unwrap();
    let mut placement = bootstrap
        .pending_placement_for_test(&operation, &snapshot)
        .unwrap();
    placement
        .copy(&snapshot, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let handoff = snapshot
        .prepare_control_handoff(&crate::storage::test_support::never_cancelled)
        .unwrap();
    placement
        .install_history(&handoff, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let before = std::fs::read(target.join("meetings.sqlite3")).unwrap();
    let registry_before = std::fs::read(target.join(".mon-scratch.sqlite3")).unwrap();
    let report = placement
        .inspect_deletion_handoff(&handoff, &crate::storage::test_support::never_cancelled)
        .unwrap();
    report.require_clean().unwrap();
    assert_eq!(
        std::fs::read(target.join("meetings.sqlite3")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read(target.join(".mon-scratch.sqlite3")).unwrap(),
        registry_before
    );
    assert_eq!(bootstrap.view().unwrap().meeting_root, storage.root());
    report
}
