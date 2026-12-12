//! Desktop execution, history and IPC view of the duplicate model cleanup.
use super::{data_maintenance::DataMaintenanceLease, *};
use crate::storage::deletion::models::cleanup;
use crate::{import_controller::ImportController, job_history, session::SessionStore};
use mon_admission::model_preparation::ModelPreparationLease;
use serde::Serialize;
use tauri::WebviewWindow;

pub(crate) use cleanup::Job;

const PENDING: &str = "モデル設定は反映済み。重複モデルの整理は未完了";
const DUPLICATES: &str = "重複モデルの整理";
/// The models of an engine that has ended (Whisper) are not duplicates of anything.
const RETIRED: &str = "使わなくなったモデルの整理";

fn cleanup_name(retired: bool) -> &'static str {
    if retired {
        RETIRED
    } else {
        DUPLICATES
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    revision: u64,
    active: Option<Job>,
}

fn snapshot(controller: &AnalysisController) -> Result<Snapshot, String> {
    controller.model_cleanup_state().map(|state| Snapshot {
        revision: state.revision,
        active: state.active,
    })
}

struct Running<'a> {
    app: &'a AppHandle,
    lease: Option<DataMaintenanceLease>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        drop(self.lease.take());
        publish(self.app);
        let _ = self.app.emit("model-inventory-changed", ());
    }
}

fn publish(app: &AppHandle) {
    if let Ok(snapshot) = snapshot(&app.state::<AnalysisController>()) {
        let _ = app.emit_to("main", "model-cleanup-changed", snapshot);
    }
}

fn history(job: &Job, state: &str, detail: Option<&str>) {
    let mut entry = job_history::Entry::new("model", &job.id, &job.target, None, state);
    entry.detail = detail.map(str::to_owned);
    if state == "attention" {
        entry.finished_at = Some(entry.observed_at);
    }
    job_history::record(entry);
}

/// The refusal of a recording while a cleanup runs. The cleanup of the models
/// of an ended engine names itself differently from the cleanup of duplicates;
/// the sentence after the name is the same.
pub(super) fn recording_refusal(retired: bool) -> mon_contracts::AppError {
    let activity = if retired {
        "使わなくなったモデルを整理中"
    } else {
        "重複モデルを整理中"
    };
    mon_contracts::AppError {
        code: "recording_model_cleanup_not_started".into(),
        message: format!(
            "{activity}です。録音は開始していません。整理が完了してから再試行してください。"
        ),
        operation_id: None,
        retry_disposition: mon_contracts::RetryDisposition::NotStarted,
    }
}

fn job(id: Option<&str>, target: &str, applied_package: Option<&str>, retired: bool) -> Job {
    Job {
        id: id.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned),
        target: if target.is_empty() {
            "ローカルAI"
        } else {
            target
        }
        .to_owned(),
        started_at_ms: chrono::Utc::now().timestamp_millis() as u64,
        applied_package: applied_package.map(str::to_owned),
        retired,
    }
}

impl AnalysisController {
    fn start_model_cleanup<'a>(
        app: &'a AppHandle,
        job: &Job,
        preparation: Option<&ModelPreparationLease<'_>>,
    ) -> Result<Option<Running<'a>>, String> {
        let importing = app.state::<ImportController>().snapshot()?;
        let recording = app.state::<SessionStore>().snapshot().is_active();
        let lease = app.state::<Self>().begin_model_cleanup(
            job.clone(),
            recording,
            importing.busy || importing.recording_blocked,
            preparation,
        )?;
        Ok(lease.map(|lease| {
            let running = Running {
                app,
                lease: Some(lease),
            };
            publish(app);
            history(job, "running", None);
            running
        }))
    }

    fn execute_model_cleanup(
        app: &AppHandle,
        job: &Job,
        running: &Running<'_>,
        targets: Vec<cleanup::Target>,
    ) -> Result<(), String> {
        let lease = running.lease.as_ref().unwrap();
        let root = app.state::<Storage>().native_models_root()?.to_owned();
        let storage = app.state::<Storage>();
        let _measure = crate::operation_observation::Scope::enter("model_cleanup", |_| {});
        cleanup::execute(&storage, &root, targets, job, lease)
    }

    pub(crate) fn finish_model_application(
        app: &AppHandle,
        preparation: &ModelPreparationLease<'_>,
        history_id: Option<&str>,
        target: &str,
        package: &str,
    ) {
        let controller = app.state::<Self>();
        controller.model_application_finished();
        let job = job(history_id, target, Some(package), false);
        let mut started = false;
        let result = (|| -> Result<bool, String> {
            let storage = app.state::<Storage>();
            if cleanup::plan(&storage, Some(package))?.is_empty() {
                return Ok(true);
            }
            let Some(running) = Self::start_model_cleanup(app, &job, Some(preparation))? else {
                return Ok(false);
            };
            started = true;
            let targets = cleanup::plan(&storage, Some(package))?;
            Self::execute_model_cleanup(app, &job, &running, targets)?;
            Ok(true)
        })();
        match result {
            Ok(true) if history_id.is_some() || started => history(&job, "succeeded", None),
            Ok(true) => {}
            Ok(false) => history(&job, "attention", Some(PENDING)),
            Err(error) => {
                controller.disable_model_cleanup();
                crate::internal_logs::report_error("model_cleanup", &error);
                history(&job, "attention", Some(PENDING));
            }
        }
    }

    pub(super) fn cleanup_models(app: &AppHandle) {
        let controller = app.state::<Self>();
        let storage = app.state::<Storage>();
        while !storage.data_write_blocked() && controller.model_cleanup_allowed() {
            let result = (|| -> Result<bool, String> {
                let Some(target) = cleanup::plan(&storage, None)?.into_iter().next() else {
                    return Ok(false);
                };
                let name = cleanup_name(target.retired());
                let job = target
                    .job()
                    .cloned()
                    .unwrap_or_else(|| job(None, name, None, target.retired()));
                let Some(running) = Self::start_model_cleanup(app, &job, None)? else {
                    return Ok(false);
                };
                let result = (|| {
                    let mut targets: Vec<_> = cleanup::plan(&storage, None)?
                        .into_iter()
                        .filter(|updated| updated.package() == target.package())
                        .take(1)
                        .collect();
                    if let Some(package) = job.applied_package.as_deref() {
                        targets.extend(cleanup::plan(&storage, Some(package))?);
                    }
                    Self::execute_model_cleanup(app, &job, &running, targets)
                })();
                let cancelled = running
                    .lease
                    .as_ref()
                    .is_some_and(DataMaintenanceLease::cancelled);
                drop(running);
                match &result {
                    Ok(()) => history(&job, "succeeded", None),
                    Err(_) if cancelled => {
                        history(&job, "interrupted", Some(&format!("{name}を中断しました")))
                    }
                    Err(_) if job.applied_package.is_some() => {
                        history(&job, "attention", Some(PENDING))
                    }
                    Err(_) => history(
                        &job,
                        "failed",
                        Some(&format!("{name}を完了できませんでした")),
                    ),
                }
                if cancelled {
                    Ok(false)
                } else {
                    result.map(|_| true)
                }
            })();
            match result {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    controller.disable_model_cleanup();
                    crate::internal_logs::report_error("model_cleanup", &error);
                    break;
                }
            }
        }
    }
}

#[tauri::command]
pub(crate) fn get_model_cleanup(
    window: WebviewWindow,
) -> Result<Snapshot, mon_contracts::AppError> {
    let app = crate::data_app(&window)
        .map_err(|error| mon_contracts::AppError::from_command("get_model_cleanup", error))?;
    snapshot(&app.state::<AnalysisController>())
        .map_err(|error| mon_contracts::AppError::from_command("get_model_cleanup", error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_cleanup_of_an_ended_engine_has_its_own_history_name() {
        assert_eq!(cleanup_name(true), "使わなくなったモデルの整理");
        assert_eq!(cleanup_name(false), "重複モデルの整理");
    }

    #[test]
    fn the_refusal_of_a_recording_names_the_running_cleanup() {
        let retired = recording_refusal(true);
        assert_eq!(
            retired.message,
            "使わなくなったモデルを整理中です。録音は開始していません。整理が完了してから再試行してください。"
        );
        let duplicates = recording_refusal(false);
        assert_eq!(
            duplicates.message,
            "重複モデルを整理中です。録音は開始していません。整理が完了してから再試行してください。"
        );
        assert_eq!(retired.code, duplicates.code);
        assert_eq!(retired.code, "recording_model_cleanup_not_started");
    }

    #[test]
    fn the_screens_learn_that_a_cleanup_is_of_an_ended_engine() {
        let retired = serde_json::to_value(job(None, "Whisperモデル", None, true)).unwrap();
        assert_eq!(retired["retired"], true);
        // The cleanup of duplicates keeps the shape the screens always had.
        let duplicates = serde_json::to_value(job(None, "重複モデルの整理", None, false)).unwrap();
        assert!(duplicates.get("retired").is_none());
    }
}
