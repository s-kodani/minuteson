//! Synthetic maintenance admission for retained storage tests in this crate.
use mon_core::operation::MaintenanceAdmission;

/// Stand-in for desktop `AnalysisController` admission in storage-only test builds.
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DataMaintenanceLease;

impl MaintenanceAdmission for DataMaintenanceLease {
    fn validate_active(&self) -> Result<(), String> {
        Ok(())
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
