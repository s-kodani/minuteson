//! Desktop connection to the shared admission gate: the worker thread,
//! application observations, events and logs. The gate itself is `mon-admission`.
use crate::storage::{JobSnapshot, Storage};
use mon_admission::{Admission, RecordingRefusal};
use mon_core::operation::NoticeAdmission;
use std::cell::RefCell;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

pub(crate) mod commands;
pub(crate) mod data_maintenance {
    pub(crate) use mon_admission::data_maintenance::*;
}
pub(crate) mod job_context;
pub(crate) mod model_cleanup;
mod model_preparation;
pub(crate) mod runners;

/// The application's one `Admission`. Reservations are made on it directly;
/// the methods here connect the operations that also need the application.
#[derive(Default)]
pub struct AnalysisController {
    admission: Admission,
}

impl std::ops::Deref for AnalysisController {
    type Target = Admission;

    fn deref(&self) -> &Admission {
        &self.admission
    }
}

// A trait bound does not look through `Deref`; notification readers pass the
// controller itself.
impl NoticeAdmission for AnalysisController {
    type Lease = data_maintenance::NoticeStorageLease;
    fn try_begin_scoped_notice_storage(
        &self,
        meeting: Option<&str>,
    ) -> Result<Option<Self::Lease>, String> {
        self.admission.try_begin_scoped_notice_storage(meeting)
    }
}

impl AnalysisController {
    pub fn kick(app: &AppHandle) -> Result<(), String> {
        if app
            .try_state::<crate::startup_attention::Startup>()
            .is_some_and(|s| !s.ready_for_work())
        {
            return Ok(());
        }
        if app.state::<Storage>().data_write_blocked()
            || app
                .state::<crate::capture_test::CaptureTests>()
                .recovery_blocked()
        {
            return Ok(());
        }
        let importing = app
            .state::<crate::import_controller::ImportController>()
            .snapshot()?;
        if importing.busy || importing.recording_blocked {
            return Ok(());
        }
        if !app.state::<Self>().request_worker()? {
            return Ok(());
        }
        let app = app.clone();
        std::thread::spawn(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Self::work(&app)));
            let controller = app.state::<Self>();
            controller.finish_worker();
            if result.is_err() {
                crate::internal_logs::report_error(
                    "analysis",
                    "解析ワーカーが予期せず停止しました",
                );
                let _ = app.emit(
                    "analysis-worker-error",
                    "解析ワーカーが予期せず停止しました。再起動後に再開状態を確認してください",
                );
            }
            if result.is_ok() {
                Self::cleanup_models(&app);
            }
            if controller.worker_wake_due() {
                let _ = Self::kick(&app);
            }
        });
        Ok(())
    }

    fn work(app: &AppHandle) {
        loop {
            let controller = app.state::<Self>();
            let stopping = || {
                app.state::<Storage>().data_write_blocked()
                    || app
                        .state::<crate::capture_test::CaptureTests>()
                        .recovery_blocked()
                    || controller.shutting_down()
                    || controller.worker_blocked()
            };
            if stopping() {
                return;
            }
            if let Err(error) = app.state::<Storage>().drain_post_analysis(&stopping) {
                crate::internal_logs::report_error("post_analysis", &error);
                let _ = app.emit("analysis-worker-error", error.to_string());
            }
            if let Err(error) =
                crate::analysis_flow::advance(&app.state::<Storage>(), &stopping, &|flow| {
                    if flow.stage == "review" {
                        let _ = app.emit("analysis-version-changed", &flow.meeting_id);
                        // 登録した声の自動適用と話者の補完は、話者分離を反映した工程だけに続く。
                        if flow.diarization_job.is_some() {
                            if let Err(error) = crate::speaker_completion::after_analysis(
                                &app.state::<Storage>(),
                                &flow.meeting_id,
                            ) {
                                crate::internal_logs::report_error("speaker_completion", &error);
                                let _ = app.emit(
                                    "analysis-worker-error",
                                    format!("話者補完の開始を確認できません：{}", error),
                                );
                            }
                        }
                    }
                    let _ = app.emit("analysis-flow-changed", flow);
                })
            {
                crate::internal_logs::report_error("analysis", &error.to_string());
                let _ = app.emit("analysis-worker-error", error.to_string());
            }
            let Some(claimed) = controller.claim_inference_job(&app.state::<Storage>()) else {
                return;
            };
            match claimed {
                Ok(Some((job, _meeting_owner))) => {
                    let _log_scope =
                        crate::internal_logs::Scope::enter(crate::internal_logs::Context {
                            category: job.kind.to_string(),
                            meeting_id: Some(job.meeting_id.clone()),
                            job_id: Some(job.id.clone()),
                            operation_id: Some(job.operation_id.clone()),
                        });
                    emit(app, job.clone());
                    let stopping = || controller.shutting_down();
                    let storage = app.state::<Storage>();
                    let announced = RefCell::new(job.clone());
                    let progress = |job: JobSnapshot| {
                        let event = job_event(&announced.borrow(), &job);
                        announced.replace(job.clone());
                        emit_as(app, event, job);
                    };
                    let context =
                        job_context::JobContext::new(&storage, &job, &stopping, &progress, app);
                    let runner = runners::get(job.kind);
                    let result = runner.run(&context);
                    runners::after_success(
                        &result,
                        || context.snapshot(),
                        |succeeded| runner.after_success(&context, succeeded),
                        |error| {
                            crate::internal_logs::report_error(error.category, &error.detail);
                            if let Some(message) = error.message {
                                context.emit("analysis-worker-error", message);
                            }
                        },
                    );
                    if let Err(error) = result {
                        let storage = app.state::<Storage>();
                        let failed = storage.get_job(&job.id).and_then(|current| {
                            if current.state == "failed" {
                                return Ok(current);
                            }
                            storage.finish_job(
                                &job.id,
                                current.completed_units,
                                "failed",
                                Some(runner.failure_code(&job, &error)),
                            )
                        });
                        // Retain detailed diagnostics locally, without transcript text.
                        crate::internal_logs::report_error("analysis", &error.to_string());
                        if let Some(failed) = failed.ok().or_else(|| {
                            storage
                                .get_job(&job.id)
                                .ok()
                                .filter(|current| current.state == "failed")
                        }) {
                            emit(app, failed);
                        } else {
                            let _ = app.emit("analysis-worker-error", error.to_string());
                        }
                    }
                    if controller.worker_may_run() {
                        let _ = app.state::<Storage>().resume_recording_jobs();
                    }
                }
                Ok(None) => {
                    // Enqueue can wake us while the previous job is finishing.
                    // The thread epilogue clears busy and checks wake atomically.
                    if controller.wake_pending() == Some(true) {
                        continue;
                    }
                    // 待っている処理がないときだけ、もう読まない古いデータを消す。
                    // モデルの準備はこのワーカーと同時に動かないので、取得中のファイルには触れない。
                    // 新しい処理が入ったら途中でやめ、次に空いたときに続ける。
                    let stopping = || stopping() || controller.wake_pending() == Some(true);
                    let storage = app.state::<Storage>();
                    remove_old_data(app, &storage, &stopping);
                    return;
                }
                Err(error) => {
                    crate::internal_logs::report_error("analysis", &error.to_string());
                    let _ = app.emit("analysis-worker-error", error.to_string());
                    return;
                }
            }
        }
    }

    pub fn prepare_recording(app: &AppHandle) -> Result<(), mon_contracts::AppError> {
        let controller = app.state::<Self>();
        let reserved = (|| {
            app.state::<Storage>().require_data_writable()?;
            controller
                .reserve_recording(&app.state::<Storage>())
                .map_err(|refusal| match refusal {
                    RecordingRefusal::ModelCleanupActive { retired } => {
                        model_cleanup::recording_refusal(retired)
                    }
                    RecordingRefusal::Refused(message) => message.into(),
                })
        })();
        if let Err(error) = reserved {
            crate::import_controller::ImportController::recording_finished(app);
            return Err(error);
        }
        if let Err(error) = controller.wait_for_recording(Duration::from_secs(15)) {
            Self::recording_finished(app);
            return Err(error.into());
        }
        Ok(())
    }

    pub fn recording_finished(app: &AppHandle) {
        let controller = app.state::<Self>();
        if let Err(error) = app.state::<Storage>().resume_recording_jobs() {
            crate::internal_logs::report_error("analysis", &error.to_string());
            let _ = app.emit("analysis-worker-error", error.to_string());
        }
        crate::import_controller::ImportController::recording_finished(app);
        controller.release_recording();
        let _ = Self::kick(app);
    }

    pub(crate) fn prepare_import(
        app: &AppHandle,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), String> {
        app.state::<Storage>().require_data_writable()?;
        let c = app.state::<Self>();
        c.reserve_import(&app.state::<Storage>(), cancelled, || {
            app.state::<crate::session::SessionStore>()
                .snapshot()
                .is_active()
        })?;
        if let Err(error) = c.wait_idle_cancellable(Duration::from_secs(15), cancelled) {
            Self::import_finished(app);
            return Err(error);
        }
        Ok(())
    }
    pub(crate) fn import_finished(app: &AppHandle) {
        app.state::<Self>().release_import();
        if let Err(error) = app.state::<Storage>().resume_recording_jobs() {
            crate::internal_logs::report_error("analysis", &error.to_string());
            let _ = app.emit("analysis-worker-error", error.to_string());
        }
        let _ = Self::kick(app);
    }

    pub fn shutdown(app: &AppHandle) -> Result<(), String> {
        app.state::<Self>()
            .shutdown_and_wait(&app.state::<Storage>(), false)
    }

    pub(crate) fn shutdown_for_salvage(app: &AppHandle) -> Result<(), String> {
        app.state::<Self>()
            .shutdown_and_wait(&app.state::<Storage>(), true)
    }
}

fn remove_old_data(app: &AppHandle, storage: &Storage, stopping: &impl Fn() -> bool) {
    let report = |category, result: Result<usize, String>| {
        if let Err(error) = result {
            crate::internal_logs::report_error(category, &error);
        }
    };
    report(
        "superseded_transcripts",
        storage.remove_superseded_transcripts(stopping),
    );
    report(
        "finished_job_files",
        storage.remove_finished_job_files(stopping),
    );
    report(
        "download_leftovers",
        app.path()
            .app_data_dir()
            .map_err(|e| e.to_string())
            .and_then(|root| {
                crate::model_download::leftovers::remove(
                    &root.join(mon_native::layout::MODEL_DOWNLOADS),
                    stopping,
                )
            }),
    );
    report(
        "unused_workers",
        crate::local_engine::resident::remove_unused(storage, stopping),
    );
}

const JOB_CHANGED: &str = "analysis-job-changed";
/// 進み具合だけの変化。画面は中身で表示を更新し、処理の一覧を読み直さない。
const JOB_PROGRESS: &str = "analysis-job-progress";

/// 直前に知らせた内容から、完了した量のほかが変わったかで、知らせ方を分ける。
fn job_event(previous: &JobSnapshot, job: &JobSnapshot) -> &'static str {
    let advanced = JobSnapshot {
        completed_units: job.completed_units,
        total_units: job.total_units,
        execution_progress: job.execution_progress.clone(),
        updated_at: job.updated_at,
        ..previous.clone()
    };
    if advanced == *job {
        JOB_PROGRESS
    } else {
        JOB_CHANGED
    }
}

fn emit(app: &AppHandle, job: JobSnapshot) {
    emit_as(app, JOB_CHANGED, job);
}

fn emit_as(app: &AppHandle, event: &str, job: JobSnapshot) {
    crate::internal_logs::job(&job);
    let _ = app.emit(event, job);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(patch: serde_json::Value) -> JobSnapshot {
        let mut value = serde_json::json!({
            "id": "job", "meetingId": "meeting", "kind": "transcription", "state": "running",
            "operationId": "operation", "inputHash": "input", "specHash": "spec",
            "completedUnits": 0, "totalUnits": null, "errorCode": null, "createdAt": 1, "updatedAt": 1,
            "outputAnalysisId": null, "pauseReason": null, "retryOfJobId": null, "attempt": 1,
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn only_a_change_of_amounts_done_is_announced_as_progress() {
        let frames = serde_json::json!({"phase": "reazon_continuous", "completed": 1, "total": 2,
            "phaseCompleted": 0, "phaseTotal": 2});
        let previous = job(serde_json::json!({"executionProgress": frames}));
        for progress in [
            job(serde_json::json!({"completedUnits": 1, "totalUnits": 3, "updatedAt": 2})),
            job(serde_json::json!({})),
        ] {
            assert_eq!(job_event(&previous, &progress), "analysis-job-progress");
        }
        for change in [
            serde_json::json!({"state": "pausing"}),
            serde_json::json!({"state": "succeeded", "completedUnits": 1}),
            serde_json::json!({"pauseReason": "user"}),
            serde_json::json!({"errorCode": "failed"}),
            serde_json::json!({"outputAnalysisId": "analysis"}),
            serde_json::json!({"attempt": 2}),
            serde_json::json!({"id": "other"}),
        ] {
            assert_eq!(
                job_event(&previous, &job(change.clone())),
                "analysis-job-changed",
                "{change}"
            );
        }
    }
}
