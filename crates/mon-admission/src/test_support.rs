//! Registers the real `Admission` as the live controller of storage tests: lease
//! acquisition stays in the storage crate while the admission state is real.
use crate::Admission;
use mon_core::operation::MaintenanceAdmission;
use mon_storage::storage::Storage;
use mon_storage::test_support::admission::LiveController;

fn open_real() -> Box<dyn LiveController + Send> {
    Box::new(Admission::default())
}

pub fn install() {
    mon_storage::test_support::admission::install(open_real);
}

impl LiveController for Admission {
    fn open_data_maintenance(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(self.begin_data_maintenance(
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
        Ok(Box::new(self.begin_audio_deletion_maintenance(
            storage,
            operation,
            recording_active,
            import_blocked,
            &|| cancelled(),
        )?))
    }

    fn open_model_deletion(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(self.begin_model_deletion(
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
        Ok(Box::new(self.begin_model_deletion_maintenance(
            storage,
            operation,
            recording_active,
            import_blocked,
            &|| cancelled(),
        )?))
    }

    fn open_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String> {
        Ok(Box::new(self.begin_deletion_maintenance(
            storage,
            operation,
            recording_active,
            import_blocked,
            &|| cancelled(),
        )?))
    }

    fn open_exit(&self) -> Result<(), String> {
        self.begin_exit()
    }

    fn open_abort_shutdown(&self) {
        self.abort_shutdown();
    }

    fn open_export(&self) -> Result<Box<dyn Send>, String> {
        Ok(Box::new(self.begin_export()?))
    }

    fn open_require_storage_restart(&self) {
        self.require_storage_restart();
    }
}
