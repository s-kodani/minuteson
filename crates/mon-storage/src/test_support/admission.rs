//! Desktop registers the real `AnalysisController` before storage tests run.
//! The wrapper keeps lease acquisition in the storage crate while the live
//! admission state stays in the desktop controller.

use crate::storage::Storage;
use mon_core::operation::MaintenanceAdmission;
use std::sync::OnceLock;

pub trait LiveController: Send {
    fn open_data_maintenance(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String>;

    fn open_audio_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String>;

    fn open_model_deletion(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String>;

    fn open_model_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String>;

    fn open_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn MaintenanceAdmission + Send>, String>;

    fn open_exit(&self) -> Result<(), String>;
    fn open_abort_shutdown(&self);
    fn open_export(&self) -> Result<Box<dyn Send>, String>;

    fn open_require_storage_restart(&self);
}

static OPEN: OnceLock<fn() -> Box<dyn LiveController + Send>> = OnceLock::new();

pub fn install(open: fn() -> Box<dyn LiveController + Send>) {
    let _ = OPEN.set(open);
}

#[cfg(feature = "test-support")]
fn open() -> Box<dyn LiveController + Send> {
    OPEN.get().copied().expect(
        "実在の AnalysisController が登録されていません。Desktop の統合テストから実行してください",
    )()
}

pub struct Controller {
    inner: Box<dyn LiveController + Send>,
}

impl Controller {
    #[cfg(feature = "test-support")]
    pub fn default() -> Self {
        Self { inner: open() }
    }

    pub fn begin_data_maintenance(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Lease, String> {
        self.inner
            .open_data_maintenance(recording_active, import_blocked, &cancelled)
            .map(Lease)
    }

    pub fn begin_audio_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Lease, String> {
        self.inner
            .open_audio_deletion_maintenance(
                storage,
                operation,
                recording_active,
                import_blocked,
                &cancelled,
            )
            .map(Lease)
    }

    pub fn begin_model_deletion(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Lease, String> {
        self.inner
            .open_model_deletion(recording_active, import_blocked, &cancelled)
            .map(Lease)
    }

    pub fn begin_model_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Lease, String> {
        self.inner
            .open_model_deletion_maintenance(
                storage,
                operation,
                recording_active,
                import_blocked,
                &cancelled,
            )
            .map(Lease)
    }

    pub fn begin_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Lease, String> {
        self.inner
            .open_deletion_maintenance(
                storage,
                operation,
                recording_active,
                import_blocked,
                &cancelled,
            )
            .map(Lease)
    }

    pub fn begin_exit(&self) -> Result<(), String> {
        self.inner.open_exit()
    }

    pub fn abort_shutdown(&self) {
        self.inner.open_abort_shutdown();
    }

    pub fn begin_export(&self) -> Result<ExportGuard, String> {
        self.inner.open_export().map(ExportGuard)
    }

    pub fn require_storage_restart(&self) {
        self.inner.open_require_storage_restart();
    }
}

pub struct Lease(Box<dyn MaintenanceAdmission + Send>);

impl Lease {
    #[cfg(all(not(feature = "test-support"), unix))]
    pub(crate) fn maintenance_stub() -> Self {
        Self(Box::new(
            crate::test_support::maintenance::DataMaintenanceLease::default(),
        ))
    }

    pub fn validate_active(&self) -> Result<(), String> {
        self.0.validate_active()
    }

    pub fn validate_meeting(&self, meeting: &str) -> Result<(), String> {
        self.0.validate_meeting(meeting)
    }

    pub fn validate_model_deletion(&self) -> Result<(), String> {
        self.0.validate_model_deletion()
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancelled()
    }
}

impl MaintenanceAdmission for Lease {
    fn validate_active(&self) -> Result<(), String> {
        self.0.validate_active()
    }

    fn validate_meeting(&self, meeting: &str) -> Result<(), String> {
        self.0.validate_meeting(meeting)
    }

    fn validate_model_deletion(&self) -> Result<(), String> {
        self.0.validate_model_deletion()
    }

    fn cancelled(&self) -> bool {
        self.0.cancelled()
    }
}

pub struct ExportGuard(#[allow(dead_code)] Box<dyn Send>);
