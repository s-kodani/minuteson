//! Desktop dispatch for recording recovery snapshots and history.
use mon_recording::recording_recovery::{observe_recorder_state, Events, Reservation, SaveRequest};
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_recording::recording_recovery::{Item, Recovery, Snapshot};
use tauri::{Emitter, Manager, WebviewWindow};

fn publish(app: &tauri::AppHandle, change: impl FnOnce(&mut Snapshot)) {
    let recovery = app.state::<Recovery>();
    let snapshot = recovery.update_with_history(change, record_history);
    let _ = app.emit_to("main", "recording-recovery-changed", snapshot);
}

fn record_history(previous: &Snapshot, current: &Snapshot) {
    for entry in history_changes(previous, current) {
        crate::job_history::record(entry);
    }
}

fn history_changes(previous: &Snapshot, current: &Snapshot) -> Vec<crate::job_history::Entry> {
    current
        .items
        .iter()
        .filter_map(|item| {
            if !["queued", "running", "succeeded", "failed", "skipped"]
                .contains(&item.phase.as_str())
            {
                return None;
            }
            let prior = previous
                .items
                .iter()
                .find(|p| p.session_id == item.session_id);
            if prior.is_some_and(|prior| {
                prior.phase == item.phase
                    && prior.error == item.error
                    && prior.warning == item.warning
                    && prior.started_at_ms == item.started_at_ms
                    && prior.meeting_title == item.meeting_title
            }) {
                return None;
            }
            let mut entry = crate::job_history::Entry::new(
                "recording_save",
                &item.session_id,
                &item.meeting_title,
                Some(item.meeting_id.clone()),
                if item.phase == "skipped" {
                    "cancelled"
                } else {
                    &item.phase
                },
            );
            entry.accepted_at = item.started_at_ms;
            entry.detail = if item.phase == "skipped" {
                Some("保存対象の録音または音声が削除されたため、録音の保存を終了しました。".into())
            } else {
                item.error.clone().or_else(|| item.warning.clone())
            };
            Some(entry)
        })
        .collect()
}

/// The recording controller delegates presentation and history from stopping
/// onward. The finalizer owns terminal results; delayed outer notifications
/// cannot replace one with a stale running/error state.
pub(crate) fn observe_recorder(
    app: &tauri::AppHandle,
    previous: &crate::session::RecordingSnapshot,
    current: &crate::session::RecordingSnapshot,
) {
    use crate::session::RecordingPhase;
    let Some(session) = current.session_id.as_ref().or(previous.session_id.as_ref()) else {
        return;
    };
    let Some(meeting) = current.meeting_id.as_ref().or(previous.meeting_id.as_ref()) else {
        return;
    };
    if !matches!(
        current.phase,
        RecordingPhase::Stopping | RecordingPhase::Saving | RecordingPhase::Error
    ) || !matches!(
        current.phase,
        RecordingPhase::Stopping | RecordingPhase::Saving
    ) && !matches!(
        previous.phase,
        RecordingPhase::Stopping | RecordingPhase::Saving
    ) {
        return;
    }
    let title = app
        .state::<crate::storage::Storage>()
        .get_meeting(meeting)
        .ok()
        .flatten()
        .map(|m| m.title)
        .unwrap_or_else(|| "録音した会議".into());
    publish(app, |s| {
        observe_recorder_state(s, session, meeting, &title, current)
    });
}

pub(crate) fn run(app: &tauri::AppHandle) -> Result<(), String> {
    let recovery = app.state::<Recovery>();
    let mut reservation = recovery.reserve()?;
    run_reserved(app, &mut reservation, SaveRequest::Startup)
}
pub(crate) fn save_closed(app: &tauri::AppHandle, session: &str) -> Result<(), String> {
    let recovery = app.state::<Recovery>();
    let mut reservation = recovery.reserve()?;
    run_reserved(app, &mut reservation, SaveRequest::Stop(session))?;
    let snapshot = recovery.snapshot();
    let item = snapshot
        .items
        .iter()
        .find(|item| item.session_id == session)
        .ok_or("音声の保存対象が見つかりません")?;
    if item.phase != "succeeded" {
        return Err(item
            .error
            .clone()
            .unwrap_or_else(|| "音声を保存できませんでした".into()));
    }
    Ok(())
}
fn run_reserved(
    app: &tauri::AppHandle,
    reservation: &mut Reservation,
    request: SaveRequest<'_>,
) -> Result<(), String> {
    let (session, _) = request.target();
    let progress_app = app.clone();
    let _observations =
        crate::operation_observation::Scope::enter("recording_save", move |value| {
            publish(&progress_app, |s| {
                if let Some(item) = s.items.iter_mut().find(|i| i.phase == "running") {
                    item.progress = Some(value);
                }
            });
        });
    let recovery = app.state::<Recovery>();
    let storage = app.state::<crate::storage::Storage>();
    let result = reservation.execute(
        request,
        &storage,
        &Events {
            history: &record_history,
            emit: &|snapshot| {
                let _ = app.emit_to("main", "recording-recovery-changed", snapshot);
            },
            report_error: &|error| {
                crate::internal_logs::report_error("recovery", error);
            },
        },
    );
    let s = recovery.snapshot();
    let ids: std::collections::BTreeSet<_> = s
        .items
        .iter()
        .filter(|i| i.phase == "succeeded" && session.is_none_or(|id| id == i.session_id))
        .map(|i| i.meeting_id.clone())
        .collect();
    if !ids.is_empty() {
        crate::internal_logs::transition(
            crate::internal_logs::Context {
                category: "recovery".into(),
                ..Default::default()
            },
            "succeeded",
            "info",
            &format!("前回の音声保存 {} 件を検証して復旧しました。", ids.len()),
        );
        for item in s.items.iter().filter(|item| {
            item.phase == "succeeded" && session.is_none_or(|id| id == item.session_id)
        }) {
            crate::recorder::clear_recovered_error(app, &item.session_id);
        }
        let _ = app.emit("recordings-recovered", ids.into_iter().collect::<Vec<_>>());
        let _ = crate::analysis_worker::AnalysisController::kick(app);
    }
    result
}
#[tauri::command]
pub(crate) async fn retry_recording_recovery(
    window: WebviewWindow,
    session_id: String,
) -> Result<Snapshot, mon_contracts::AppError> {
    let result = tauri::async_runtime::spawn_blocking(move || {
        retry_recording_recovery_blocking(window, session_id)
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    result.map_err(|message| {
        mon_contracts::AppError::from_command("retry_recording_recovery", message)
    })
}

fn retry_recording_recovery_blocking(
    window: WebviewWindow,
    session_id: String,
) -> Result<Snapshot, String> {
    // Native companion creation also owns this transition and can wait for UI
    // work. Acquire it only on a blocking worker so retry cannot stop the UI
    // thread that must finish that creation.
    crate::recorder::RecorderController::with_transition(window.app_handle(), || {
        if window.label() != "main" {
            return Err("音声の保存はメイン画面だけで再試行できます".into());
        }
        if !window
            .state::<crate::startup_attention::Startup>()
            .ready_for_work()
        {
            return Err("起動処理の完了後に保存を再試行してください".into());
        }
        let recovery = window.state::<Recovery>();
        window
            .state::<crate::analysis_worker::AnalysisController>()
            .require_not_exiting()?;
        if window
            .state::<crate::session::SessionStore>()
            .snapshot()
            .is_active()
        {
            return Err("録音終了後に音声の保存を再試行してください".into());
        }
        let mut reservation = recovery.reserve()?;
        if !recovery
            .snapshot()
            .items
            .iter()
            .any(|item| item.session_id == session_id && item.phase == "failed" && !item.no_audio)
        {
            return Err("再試行できる音声の保存処理がありません".into());
        }
        publish(window.app_handle(), |s| {
            s.phase = "running".into();
            s.origin = "retry".into();
            s.target_session_id = Some(session_id.clone());
            s.error = None;
            if let Some(item) = s.items.iter_mut().find(|i| i.session_id == session_id) {
                item.phase = "queued".into();
                item.error = None;
                item.progress = None;
            }
        });
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Err(error) =
                run_reserved(&app, &mut reservation, SaveRequest::Retry(&session_id))
            {
                crate::internal_logs::report_error("recording_save", &error);
            }
        });
        Ok(recovery.snapshot())
    })
}
#[tauri::command]
pub(crate) fn get_recording_recovery(
    window: WebviewWindow,
) -> Result<Snapshot, mon_contracts::AppError> {
    let result: Result<Snapshot, String> = (|| {
        if window.label() != "main" {
            return Err("録音の保存状態はメイン画面だけで確認できます".into());
        }
        Ok(window.state::<Recovery>().snapshot())
    })();
    result
        .map_err(|message| mon_contracts::AppError::from_command("get_recording_recovery", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(session: &str, phase: &str) -> Item {
        Item {
            session_id: session.into(),
            meeting_id: format!("meeting-{session}"),
            meeting_title: "会議".into(),
            phase: phase.into(),
            started_at_ms: Some(100),
            error: None,
            warning: None,
            progress: None,
            no_audio: false,
        }
    }

    #[test]
    fn lifecycle_uses_one_session_history_and_progress_does_not_republish_another_result() {
        let initial = Snapshot::default();
        let mut running = initial.clone();
        running.items = vec![item("one", "running"), item("two", "queued")];
        let records = history_changes(&initial, &running);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "recording_save:one");
        assert!(records.iter().all(|entry| entry.kind == "recording_save"));
        let mut failed = running.clone();
        failed.items[0].phase = "failed".into();
        failed.items[0].error = Some("保存できません".into());
        assert_eq!(history_changes(&running, &failed).len(), 1);
        let mut next = failed.clone();
        next.items[1].progress = Some(crate::operation_observation::Progress {
            stage: "verifying_files".into(),
            completed: 1,
            total: None,
            unit: "bytes",
        });
        assert!(history_changes(&failed, &next).is_empty());
        next.items[0].phase = "queued".into();
        next.items[0].error = None;
        let retry = history_changes(&failed, &next);
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].id, records[0].id);
        assert_eq!(retry[0].accepted_at, Some(100));
    }

    #[test]
    fn recorder_stopping_starts_the_same_save_and_late_outer_states_do_not_replace_the_result() {
        let mut snapshot = Snapshot::default();
        let mut recording = crate::session::RecordingSnapshot {
            phase: crate::session::RecordingPhase::Stopping,
            session_id: Some("one".into()),
            meeting_id: Some("meeting-one".into()),
            ..Default::default()
        };
        observe_recorder_state(&mut snapshot, "one", "meeting-one", "会議", &recording);
        assert_eq!(snapshot.origin, "stop");
        assert_eq!(snapshot.target_session_id.as_deref(), Some("one"));
        assert_eq!(snapshot.items.len(), 1);
        let started = snapshot.items[0].started_at_ms;
        recording.phase = crate::session::RecordingPhase::Saving;
        observe_recorder_state(&mut snapshot, "one", "meeting-one", "会議", &recording);
        assert_eq!(snapshot.items[0].started_at_ms, started);
        snapshot.items[0].phase = "succeeded".into();
        snapshot.items[0].warning =
            Some("破損箇所の直前までの音声を保存しました。元音声は保持しています。".into());
        snapshot.phase = "completed".into();
        let completed = snapshot.clone();
        recording.phase = crate::session::RecordingPhase::Error;
        recording.error_message = Some("遅延した外側の失敗".into());
        observe_recorder_state(&mut snapshot, "one", "meeting-one", "会議", &recording);
        assert_eq!(snapshot.items, completed.items);
        assert!(history_changes(&completed, &snapshot).is_empty());
    }

    #[test]
    fn partial_save_warning_updates_the_same_success_history_once() {
        let running = Snapshot {
            items: vec![item("one", "running")],
            ..Default::default()
        };
        let mut completed = running.clone();
        completed.phase = "completed".into();
        completed.items[0].phase = "succeeded".into();
        completed.items[0].warning =
            Some("音声の一部を保存しました。元音声は保持しています。".into());
        let records = history_changes(&running, &completed);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "recording_save:one");
        assert_eq!(records[0].state, "succeeded");
        assert_eq!(records[0].detail, completed.items[0].warning);
        assert!(history_changes(&completed, &completed).is_empty());
        let mut corrected = completed.clone();
        corrected.items[0].warning = Some("破損箇所の直前までの音声を保存しました。".into());
        let updated = history_changes(&completed, &corrected);
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].id, records[0].id);
        assert_eq!(updated[0].detail, corrected.items[0].warning);
    }

    #[test]
    fn skipped_inventory_settles_the_same_queued_history_as_cancelled() {
        let queued = Snapshot {
            items: vec![item("deleted", "queued")],
            ..Default::default()
        };
        let mut skipped = queued.clone();
        skipped.items[0].phase = "skipped".into();
        let records = history_changes(&queued, &skipped);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "recording_save:deleted");
        assert_eq!(records[0].state, "cancelled");
        assert_eq!(records[0].accepted_at, Some(100));
        assert!(records[0].finished_at.is_some());
        assert!(records[0]
            .detail
            .as_ref()
            .is_some_and(|reason| reason.contains("削除")));
        assert!(history_changes(&skipped, &skipped).is_empty());
    }
}
