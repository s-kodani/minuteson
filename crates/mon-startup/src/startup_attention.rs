//! Immutable startup diagnostics and command admission policy.
#[cfg(any(target_os = "macos", windows))]
use crate::bootstrap::StartupStorageError;
use mon_core::observation::Progress;
use serde::Serialize;
use std::{path::Path, sync::Mutex};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResetAvailability {
    pub available: bool,
    pub reason: Option<String>,
}
impl ResetAvailability {
    pub fn unavailable(reason: String) -> Self {
        Self {
            available: false,
            reason: Some(reason.replace('\0', "\\0").chars().take(4096).collect()),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Directories,
    StorageSelection,
    StorageAdmission,
    PartialSalvage,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    stage: Stage,
    salvage_available: bool,
    message: String,
    message_truncated: bool,
    meeting_root: Option<String>,
    config_root: Option<String>,
}
#[cfg(any(test, feature = "test-support"))]
impl Failure {
    pub fn stage(&self) -> Stage {
        self.stage
    }

    pub fn salvage_available(&self) -> bool {
        self.salvage_available
    }

    pub fn meeting_root(&self) -> Option<&str> {
        self.meeting_root.as_deref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl Failure {
    pub fn new(stage: Stage, message: String, root: Option<&Path>, config: Option<&Path>) -> Self {
        let message = message.replace('\0', "\\0");
        let mut end = message.len().min(16_384);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        let path = |p: &Path| {
            let text = p.to_string_lossy();
            (p.is_absolute() && text.len() <= 8192 && !text.contains('\0'))
                .then(|| text.into_owned())
        };
        Self {
            stage,
            salvage_available: stage == Stage::PartialSalvage,
            message_truncated: end < message.len(),
            message: message[..end].to_owned(),
            meeting_root: root.and_then(path),
            config_root: config.and_then(path),
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub fn from_storage(
        stage: Stage,
        error: StartupStorageError,
        root: Option<&Path>,
        config: &Path,
    ) -> Self {
        if matches!(error, StartupStorageError::PendingSalvage) {
            return Self::new(Stage::PartialSalvage, error.into(), root, Some(config));
        }
        let salvage_available = error.salvage_available();
        let mut failure = Self::new(stage, error.into(), root, Some(config));
        failure.salvage_available = salvage_available;
        failure
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Starting,
    Ready,
    Blocked,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recovery {
    pub kind: String,
    pub review_required: bool,
    pub reasons: Vec<String>,
    pub record_path: std::path::PathBuf,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    schema_version: u8,
    platform: &'static str,
    phase: Phase,
    failure: Option<Failure>,
    #[serde(skip)]
    common_write_hold: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<Recovery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recording_recovery: Option<Progress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    move_cleanup: Option<Progress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset: Option<ResetAvailability>,
}
impl Report {
    pub fn requires_dedicated_salvage(&self) -> bool {
        self.failure
            .as_ref()
            .is_some_and(|failure| failure.stage == Stage::PartialSalvage)
    }

    pub fn with_recording_progress(mut self, progress: impl FnOnce() -> Option<Progress>) -> Self {
        if self.phase == Phase::Starting {
            self.recovery = None;
            self.recording_recovery = progress();
        }
        self
    }
}

pub struct Startup(Mutex<Report>);
impl Default for Startup {
    fn default() -> Self {
        Self(Mutex::new(Report {
            schema_version: 1,
            platform: if cfg!(windows) {
                "windows"
            } else if cfg!(target_os = "macos") {
                "macos"
            } else {
                "other"
            },
            phase: Phase::Starting,
            failure: None,
            common_write_hold: false,
            recovery: None,
            recording_recovery: None,
            move_cleanup: None,
            reset: None,
        }))
    }
}
impl Startup {
    pub fn set_reset_availability(&self, availability: ResetAvailability) {
        if let Ok(mut report) = self.0.lock() {
            report.reset = Some(availability);
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub fn move_cleanup_progress(&self, progress: Option<(u64, u64)>) {
        if let Ok(mut state) = self.0.lock() {
            if state.phase == Phase::Starting {
                state.move_cleanup = progress.map(|(completed, total)| Progress {
                    stage: "deleting_move_source".into(),
                    completed,
                    total: Some(total),
                    unit: "files",
                });
            }
        }
    }

    pub fn ready_for_work(&self) -> bool {
        self.snapshot().is_ok_and(|s| s.phase == Phase::Ready)
    }
    #[cfg(any(target_os = "macos", windows))]
    pub fn set_recovery(&self, recovery: Option<Recovery>) -> Result<(), String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "起動診断のロックを取得できません")?;
        if state.phase != Phase::Starting {
            return Err("起動結果は確定済みです".into());
        }
        state.recovery = recovery;
        Ok(())
    }
    pub fn set_common_write_hold(&self, hold: bool) -> Result<(), String> {
        let mut report = self
            .0
            .lock()
            .map_err(|_| "起動診断のロックを取得できません")?;
        if report.phase != Phase::Starting {
            return Err("起動結果は確定済みです".into());
        }
        report.common_write_hold = hold;
        Ok(())
    }
    pub fn snapshot(&self) -> Result<Report, String> {
        self.0
            .lock()
            .map(|s| s.clone())
            .map_err(|_| "起動診断のロックを取得できません".into())
    }
    fn finish(&self, failure: Option<Failure>) -> Result<(), String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "起動診断のロックを取得できません")?;
        if state.phase != Phase::Starting {
            return Err("起動診断の結果は上書きできません".into());
        }
        state.phase = if failure.is_some() {
            Phase::Blocked
        } else {
            Phase::Ready
        };
        state.failure = failure;
        state.move_cleanup = None;
        Ok(())
    }
    pub fn ready(&self) -> Result<(), String> {
        self.finish(None)
    }
    pub fn block(&self, failure: Failure) -> Result<(), String> {
        mon_core::observation::report_error("application", &format!("{failure:?}"));
        self.finish(Some(failure))
    }
    pub fn blocked(&self) -> bool {
        self.snapshot().map_or(true, |s| s.phase == Phase::Blocked)
    }
    pub fn failure_paths(
        &self,
    ) -> Result<(Option<std::path::PathBuf>, Option<std::path::PathBuf>), String> {
        let report = self.snapshot()?;
        let failure = report.failure.ok_or("起動診断を取得できません")?;
        Ok((
            failure.meeting_root.map(Into::into),
            failure.config_root.map(Into::into),
        ))
    }

    pub fn admit_command(&self, label: &str, command: &str) -> Result<(), String> {
        if command == "get_window_environment" {
            return label
                .parse::<mon_contracts::WindowRole>()
                .map(|_| ())
                .map_err(|_| "不明な画面です".into());
        }
        // The Windows title bar also runs while storage admission is pending.
        if command == "record_background_read_failure" {
            return if label == "main" {
                Ok(())
            } else {
                Err("自動確認の診断ログはメイン画面だけで記録できます".into())
            };
        }
        let report = self.snapshot()?;
        if matches!(command, "get_residency_state" | "hide_main_to_background") {
            return if label == "main" {
                Ok(())
            } else {
                Err("常駐操作はメイン画面だけで利用できます".into())
            };
        }
        if command == "get_startup_report" {
            return if label == "main" {
                Ok(())
            } else {
                Err("起動診断はメイン画面だけで確認できます".into())
            };
        }
        if matches!(
            command,
            "get_salvage_state"
                | "recheck_salvage_environment"
                | "open_salvage"
                | "choose_salvage_folder"
                | "inspect_salvage"
                | "commit_salvage"
                | "cancel_salvage_work"
                | "leave_salvage"
        ) {
            return if label == "main"
                && report.phase == Phase::Blocked
                && report
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.salvage_available)
            {
                Ok(())
            } else {
                Err("現在の状態ではデータ復元を開始できません".into())
            };
        }
        if matches!(command, "get_salvage_result" | "get_salvage_source_cleanup") {
            return if label == "main" && report.phase == Phase::Ready {
                Ok(())
            } else {
                Err("起動後のメイン画面だけで復元結果を確認できます".into())
            };
        }
        if command == "export_salvage_edits" {
            return if label == "main" && report.phase == Phase::Ready {
                Ok(())
            } else {
                Err("起動後のメイン画面だけで未保存の入力を退避できます".into())
            };
        }
        if command == "delete_salvage_source" && (label != "main" || report.phase != Phase::Ready) {
            return Err("復元先で起動したメイン画面だけで元データを削除できます".into());
        }
        if report
            .failure
            .as_ref()
            .is_some_and(|f| f.stage == Stage::PartialSalvage)
            && matches!(
                command,
                "get_startup_reset_preview"
                    | "choose_startup_reset_backup_directory"
                    | "start_startup_reset"
                    | "get_startup_reset_state"
            )
        {
            return Err("データ復元を終了してから初期化を確認してください".into());
        }
        if matches!(
            command,
            "retry_startup"
                | "get_startup_reset_preview"
                | "choose_startup_reset_backup_directory"
                | "start_startup_reset"
                | "get_startup_reset_state"
        ) {
            return if label == "main" && report.phase == Phase::Blocked {
                Ok(())
            } else {
                Err("起動復旧の画面だけで操作できます".into())
            };
        }
        if command == "quit_blocked_startup" {
            return if label == "main" && report.phase == Phase::Blocked {
                Ok(())
            } else {
                Err("起動拒否の終了操作は対象のメイン画面だけで行えます".into())
            };
        }
        if report.phase == Phase::Ready {
            if (report.common_write_hold
                || report.recovery.as_ref().is_some_and(|r| r.review_required))
                && !matches!(
                    command,
                    "get_internal_logs"
                        | "get_recording_recovery"
                        | "recheck_startup_recovery"
                        | "restart_after_recovery_review"
                        | "get_storage_bootstrap"
                        | "list_meetings"
                        | "get_meeting_list_diagnostics"
                        | "get_storage_write_state"
                        | "get_meeting"
                        | "list_restored_meeting_ids"
                        | "get_current_analysis"
                        | "get_transcript_draft"
                        | "get_minutes_markdown"
                        | "get_meeting_body_for_review"
                        | "get_minutes_source"
                        | "get_meeting_audio_summary"
                        | "get_data_operation"
                        | "get_data_operation_availability"
                        | "get_deletion_items"
                        | "get_meeting_deletion_availability"
                        | "get_audio_deletion_items"
                        | "get_audio_deletion_paths"
                        | "get_model_deletion_items"
                        | "get_audio_import"
                        | "get_recording_snapshot"
                        | "get_capture_test_snapshot"
                        | "get_analysis_flow"
                        | "get_analysis_jobs"
                        | "get_analysis_notification_jobs"
                        | "get_analysis_notification_output"
                        | "get_ready_analysis_flows"
                        | "get_analysis_preparations"
                        | "get_meeting_analysis_audio"
                        | "get_ui_preferences"
                        | "get_model_download_guidance"
                        | "list_job_history"
                        | "get_asr_preferences"
                        | "get_asr_backends"
                        | "get_diarization_preferences"
                        | "get_minutes_preferences"
                        | "get_minutes_prompt_preferences"
                        | "get_voice_matching_preferences"
                        | "get_speaker_completion_preferences"
                        | "get_voice_people"
                        | "get_voice_context"
                        | "get_model_profiles"
                        | "get_model_placements"
                        | "get_recording_microphone_selection"
                        | "get_application_close_activity"
                        | "finish_main_close"
                        | "open_main_window"
                )
            {
                return Err("保存先の確認が必要です。現在は会議の閲覧のみ利用できます".into());
            }
            Ok(())
        } else {
            Err("まだアプリを開ける状態か確認できていません。起動時の案内を確認してください".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dedicated_salvage_excludes_ordinary_storage_and_startup_reset_commands() {
        let startup = Startup::default();
        assert!(startup.admit_command("main", "open_salvage").is_err());
        startup
            .block(Failure::new(
                Stage::PartialSalvage,
                "救出".into(),
                None,
                None,
            ))
            .unwrap();
        for command in [
            "open_salvage",
            "commit_salvage",
            "get_salvage_state",
            "leave_salvage",
        ] {
            assert!(startup.admit_command("main", command).is_ok());
            assert!(startup.admit_command("recorder", command).is_err());
        }
        for command in [
            "start_startup_reset",
            "get_startup_reset_preview",
            "get_salvage_result",
            "get_salvage_source_cleanup",
            "delete_salvage_source",
            "list_meetings",
            "create_meeting",
        ] {
            assert!(startup.admit_command("main", command).is_err());
        }
    }

    #[test]
    fn ready_main_can_review_source_cleanup_while_shared_write_hold_prevents_deletion() {
        let startup = Startup::default();
        startup.ready().unwrap();
        assert!(startup
            .admit_command("main", "get_salvage_source_cleanup")
            .is_ok());
        assert!(startup
            .admit_command("main", "delete_salvage_source")
            .is_ok());
        assert!(startup
            .admit_command("recorder", "delete_salvage_source")
            .is_err());
        let read_only = Startup::default();
        read_only.set_common_write_hold(true).unwrap();
        read_only.ready().unwrap();
        assert!(read_only
            .admit_command("main", "get_salvage_source_cleanup")
            .is_ok());
        assert!(read_only
            .admit_command("main", "delete_salvage_source")
            .is_err());
    }

    #[test]
    fn recovery_commands_are_main_only_and_never_unlock_normal_storage_commands() {
        let startup = Startup::default();
        assert!(startup.admit_command("main", "retry_startup").is_err());
        startup
            .block(Failure::new(
                Stage::StorageSelection,
                "busy".into(),
                None,
                None,
            ))
            .unwrap();
        assert!(startup.admit_command("main", "retry_startup").is_ok());
        for label in ["recorder", "recording-confirmation", "unknown"] {
            assert!(startup.admit_command(label, "retry_startup").is_err());
        }
        for command in ["start_recording", "list_meetings", "finish_main_close"] {
            assert!(startup.admit_command("main", command).is_err());
        }
        for command in [
            "open_salvage",
            "recheck_salvage_environment",
            "commit_salvage",
        ] {
            assert!(startup.admit_command("main", command).is_err());
        }
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn recovered_pending_startup_allows_reading_but_never_dispatches_mutations() {
        let s = Startup::default();
        s.set_recovery(Some(Recovery {
            kind: "device_changed".into(),
            review_required: true,
            reasons: vec!["保存先移動が未完了です".into()],
            record_path: "/config/previous-bootstrap.json".into(),
        }))
        .unwrap();
        s.ready().unwrap();
        for command in [
            "list_meetings",
            "get_meeting",
            "get_minutes_markdown",
            "get_startup_report",
            "finish_main_close",
        ] {
            assert!(s.admit_command("main", command).is_ok(), "{command}");
        }
        for command in [
            "start_recording",
            "start_data_operation",
            "rename_meeting",
            "save_minutes_markdown",
            "start_capture_test",
        ] {
            assert!(s.admit_command("main", command).is_err(), "{command}");
        }
        assert!(s.snapshot().unwrap().recovery.unwrap().review_required);
    }
    #[test]
    fn starting_and_blocked_reject_every_normal_operation_and_never_reset() {
        let s = Startup::default();
        for label in ["main", "recorder", "recording-confirmation", "unknown"] {
            for command in [
                "create_meeting",
                "start_recording",
                "stop_recording",
                "start_data_operation",
                "get_recording_snapshot",
                "unknown",
            ] {
                assert!(s.admit_command(label, command).is_err());
            }
        }
        s.block(Failure::new(
            Stage::StorageAdmission,
            "元診断".into(),
            Some(Path::new("/a")),
            None,
        ))
        .unwrap();
        let before = s.snapshot().unwrap();
        assert!(s.ready().is_err());
        assert!(s
            .block(Failure::new(Stage::Directories, "new".into(), None, None))
            .is_err());
        assert_eq!(s.snapshot().unwrap(), before);
        assert!(s.admit_command("main", "get_startup_report").is_ok());
        assert!(s.admit_command("main", "quit_blocked_startup").is_ok());
        for label in ["recorder", "recording-confirmation", "unknown"] {
            assert!(s.admit_command(label, "quit_blocked_startup").is_err());
            assert!(s.admit_command(label, "get_startup_report").is_err());
        }
        assert!(s.admit_command("main", "get_recording_snapshot").is_err());
    }
    #[test]
    fn ready_preserves_normal_dispatch_but_cannot_use_failure_exit() {
        let s = Startup::default();
        assert!(s.admit_command("main", "quit_blocked_startup").is_err());
        s.ready().unwrap();
        assert!(s.admit_command("main", "create_meeting").is_ok());
        assert!(s.admit_command("recorder", "stop_recording").is_ok());
        assert!(s.admit_command("main", "quit_blocked_startup").is_err());
    }
    #[test]
    fn diagnosis_is_bounded_on_utf8_and_keeps_stage_without_guessing_cause() {
        let f = Failure::new(
            Stage::StorageSelection,
            format!("{}\0", "故障".repeat(6000)),
            Some(Path::new("relative")),
            Some(Path::new(&mon_storage::test_support::absolute("/config"))),
        );
        assert!(f.message.len() <= 16_384 && f.message_truncated);
        assert!(f.meeting_root.is_none());
        let v = serde_json::to_value(f).unwrap();
        assert_eq!(v["stage"], "storage_selection");
        assert_eq!(v["salvageAvailable"], false);
        assert_eq!(
            v["configRoot"],
            mon_storage::test_support::absolute("/config")
        );
        assert!(v.get("messageTruncated").is_some());
        assert!(v.get("message_truncated").is_none());
    }
    #[test]
    fn report_wire_is_exact_and_read_access_stays_main_only_when_ready() {
        let s = Startup::default();
        s.ready().unwrap();
        assert_eq!(
            serde_json::to_value(s.snapshot().unwrap()).unwrap(),
            serde_json::json!({"schemaVersion":1,"platform":if cfg!(windows){"windows"}else if cfg!(target_os="macos"){"macos"}else{"other"},"phase":"ready","failure":null})
        );
        assert!(s.admit_command("recorder", "get_startup_report").is_err());
    }
    #[test]
    fn background_read_diagnostics_are_main_only_before_storage_admission() {
        let startup = Startup::default();
        let command = "record_background_read_failure";
        assert!(startup.admit_command("main", command).is_ok());
        assert!(startup.admit_command("recorder", command).is_err());
        assert!(startup
            .admit_command("recording-confirmation", command)
            .is_err());
    }
    #[test]
    fn poisoned_diagnostic_lock_denies_commands_but_keeps_os_exit_path() {
        let s = Startup::default();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = s.0.lock().unwrap();
            panic!("synthetic diagnostic lock failure");
        }));
        assert!(s.snapshot().is_err());
        assert!(s.admit_command("main", "create_meeting").is_err());
        assert!(s.admit_command("main", "get_startup_report").is_err());
        assert!(s.blocked());
    }
}
