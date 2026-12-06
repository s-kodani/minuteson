//! Desktop connection to the device-local history of `mon-history`: change
//! events to the main window, the diagnostic log and the IPC command.
use crate::storage::Storage;
use mon_history::{BackfillSource, Callbacks, Page, Query};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[cfg(test)]
pub(crate) use mon_history::ModelHistoryFixture;
pub(crate) use mon_history::{
    analysis, clear, clear_for_new_workspace, flush, model_stage, record, remove_meeting, Entry,
};

/// The backfill reads the meeting data of the running application.
fn backfill_source(app: &AppHandle) -> impl BackfillSource {
    let app = app.clone();
    move |backfill: &dyn Fn(&Storage) -> Result<(), String>| {
        app.try_state::<Storage>()
            .ok_or_else(|| "履歴の元になる会議データを読み込めません".to_owned())
            .and_then(|storage| backfill(&storage))
    }
}

pub(crate) fn initialize(app: &AppHandle, root: std::path::PathBuf) {
    let app = app.clone();
    mon_history::initialize(
        root,
        Callbacks {
            changed: Box::new(move || {
                let _ = app.emit_to("main", "job-history-changed", ());
            }),
            failed: Box::new(|error| crate::internal_logs::report_error("job_history", error)),
        },
    );
}

pub(crate) fn start_backfill(app: &AppHandle) {
    mon_history::start_backfill(backfill_source(app));
}

#[tauri::command]
pub(crate) async fn list_job_history(
    window: WebviewWindow,
    query: Query,
) -> Result<Page, mon_contracts::AppError> {
    let result = async move {
        let app = crate::minutes_app(&window)?;
        tauri::async_runtime::spawn_blocking(move || {
            let storage = app.state::<Storage>();
            mon_history::list(&storage, query, backfill_source(&app))
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    result.map_err(|message| mon_contracts::AppError::from_command("list_job_history", message))
}
