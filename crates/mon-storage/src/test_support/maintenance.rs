//! Synthetic maintenance admission for retained storage tests in this crate.
use mon_core::operation::MaintenanceAdmission;
use std::cell::Cell;

thread_local! {
    static EXITED: Cell<bool> = const { Cell::new(false) };
}

/// Stand-in for desktop `AnalysisController` admission in storage-only test builds.
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DataMaintenanceLease;

impl MaintenanceAdmission for DataMaintenanceLease {
    fn validate_active(&self) -> Result<(), String> {
        if EXITED.get() {
            Err("maintenance exit requested".into())
        } else {
            Ok(())
        }
    }

    fn validate_meeting(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn validate_model_deletion(&self) -> Result<(), String> {
        Ok(())
    }

    fn cancelled(&self) -> bool {
        false
    }
}

// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
#[cfg(feature = "test-support")]
pub fn global_lease() -> DataMaintenanceLease {
    EXITED.set(false);
    DataMaintenanceLease
}
