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
}
