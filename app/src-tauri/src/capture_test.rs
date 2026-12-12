//! Tauri connection of the five-second capture test: recording, import and
//! analysis admission, the bundled helper, playback and change notifications.
//! The owned test, its private files and post-stop collection are in
//! `mon_recording::capture_test`.
pub(crate) mod commands;
use crate::analysis_worker::AnalysisController;
use crate::import_controller::ImportController;
use crate::playback::{PlaybackInfo, PlaybackPreparations, PlaybackStore};
use crate::recorder::RecorderController;
use crate::session::SessionStore;
use crate::storage::Storage;
pub(crate) use mon_recording::capture_test::{
    recovery, CaptureTests, ImportExpectation, Request, Snapshot,
};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

fn publisher(app: &AppHandle) -> impl Fn(Snapshot) + '_ {
    move |snapshot| {
        let _ = app.emit("capture-test-changed", Some(snapshot));
    }
}
pub(crate) fn initialize(app: &AppHandle, root: &std::path::Path) -> Result<(), String> {
    app.state::<CaptureTests>().configure_recovery(root)?;
    let handle = app.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("mon-test-audio-recovery".into())
        .spawn(move || {
            let _ = recover(&handle, None);
            // Cleanup belongs to the native controller, not a UI panel.
            // Retrying only an attention revision retains the same owned
            // targets and never kills a live writer or scans by filename.
            loop {
                std::thread::sleep(Duration::from_secs(30));
                if let Some(revision) = handle.state::<CaptureTests>().idle_recovery_retry() {
                    let _ = recover(&handle, Some(revision));
                }
            }
        })
    {
        app.state::<CaptureTests>()
            .recovery_attention(format!("テスト音声の回復処理を開始できません: {error}"))?;
    }
    Ok(())
}
fn recover(app: &AppHandle, expected_revision: Option<u64>) -> Result<recovery::Snapshot, String> {
    let result = RecorderController::with_transition(app, || {
        app.state::<CaptureTests>()
            .reconcile_recovery(expected_revision)
    })?;
    let _ = app.emit("capture-test-recovery-changed", &result);
    if result.phase == "clear" {
        let _ = AnalysisController::kick(app);
    }
    Ok(result)
}
pub(crate) fn start(app: &AppHandle, request: Request) -> Result<Snapshot, String> {
    RecorderController::with_transition(app, || {
        let initial = app.state::<CaptureTests>().reserve(request.clone())?;
        let _ = app.emit("capture-test-changed", Some(&initial));
        // Record an owned terminal failure even when preflight rejects the
        // request. Losing its reply must not require resending start to
        // discover whether anything was accepted.
        let admission = (|| {
            if let Some(retired) = app.state::<AnalysisController>().model_cleanup_retired() {
                return Err(mon_admission::model_cleanup::cleanup_blocks_capture_test(
                    retired,
                ));
            }
            if app.state::<SessionStore>().snapshot().is_active()
                || app
                    .state::<crate::recording_confirmation::StopDecisionStore>()
                    .snapshot()
                    .visible()
            {
                return Err("録音または録音確認が進行中です".to_string());
            }
            app.state::<Storage>().require_data_writable()?;
            request
                .expected_import
                .require(&app.state::<ImportController>().snapshot()?)
        })();
        if let Err(error) = admission {
            publisher(app)(app.state::<CaptureTests>().reject(&request.run_id, error)?);
            return app
                .state::<CaptureTests>()
                .snapshot(Some(&request.run_id))?
                .ok_or("録音前テストの受付結果がありません".into());
        }
        let owner = app.clone();
        let id = request.run_id.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("mon-capture-test".into())
            .spawn(move || worker(owner, request))
        {
            publisher(app)(app.state::<CaptureTests>().reject(&id, error.to_string())?);
        }
        app.state::<CaptureTests>()
            .snapshot(Some(&id))?
            .ok_or("録音前テストの受付結果がありません".into())
    })
}
fn worker(app: AppHandle, request: Request) {
    let id = request.run_id.clone();
    let tests = app.state::<CaptureTests>();
    let cancel = match tests.cancellation() {
        Some(c) => c,
        None => return,
    };
    let cancelled = || cancel.load(Ordering::Acquire);
    let publish = publisher(&app);
    let mut priority = false;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let session = RecorderController::with_transition(&app, || {
            if cancelled() {
                return Err("録音前テストを取り消しました".into());
            }
            if app.state::<SessionStore>().snapshot().is_active() {
                return Err("別の録音が進行中です".into());
            }
            ImportController::prepare_recording_checked(&app, &request.expected_import)?;
            AnalysisController::prepare_recording(&app)?;
            priority = true;
            if cancelled() {
                return Err("録音前テストを取り消しました".into());
            }
            let inputs = RecorderController::inputs(&app)?;
            inputs.require_microphone(&request.microphone_uid)?;
            RecorderController::require_scope(&app, &request.capture_scope)?;
            let microphone_name = inputs
                .devices
                .iter()
                .find(|d| d.uid == request.microphone_uid)
                .map(|d| d.name.clone());
            let application_name = if let Some(identity) = &request.capture_scope.application {
                RecorderController::applications(&app)?
                    .applications
                    .into_iter()
                    .find(|a| {
                        a.pid == identity.pid
                            && a.bundle_identifier == identity.bundle_identifier
                            && a.launch_time_us == identity.launch_time_us
                    })
                    .map(|a| a.name)
            } else {
                None
            };
            let binary = crate::recorder::probe_path(&app)?;
            tests.launch(
                &request,
                &binary,
                microphone_name,
                application_name,
                &cancel,
                &publish,
            )
        })?;
        tests.capture(&request, &session, &cancel, &publish)
    }))
    .unwrap_or_else(|_| Err("録音前テストの処理が停止しました".into()));
    tests.release_helper(&id, &publish);
    let _ = RecorderController::with_transition(&app, || {
        let updated = tests.finish(&id, result, &cancel).map(&publish);
        if priority {
            AnalysisController::recording_finished(&app);
        }
        updated
    });
}
pub(crate) fn cancel(app: &AppHandle, id: &str) -> Result<Snapshot, String> {
    app.state::<CaptureTests>().cancel(id, &publisher(app))
}
pub(crate) fn discard(app: &AppHandle, id: &str) -> Result<(), String> {
    RecorderController::with_transition(app, || {
        app.state::<CaptureTests>()
            .discard(&app.state::<PlaybackStore>(), id)?;
        let _ = app.emit("capture-test-changed", Option::<Snapshot>::None);
        Ok(())
    })
}
pub(crate) fn levels(
    app: &AppHandle,
    id: &str,
) -> Result<crate::input_levels::InputLevels, String> {
    app.state::<CaptureTests>().levels(id)
}
pub(crate) fn prepare_playback(
    app: &AppHandle,
    id: &str,
    kind: &str,
    preparation_id: &str,
) -> Result<PlaybackInfo, String> {
    app.state::<CaptureTests>().prepare_playback(
        &app.state::<PlaybackPreparations>(),
        &app.state::<PlaybackStore>(),
        id,
        kind,
        preparation_id,
    )
}
