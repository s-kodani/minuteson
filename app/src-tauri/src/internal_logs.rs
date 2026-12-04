//! Desktop access to internal logs and analysis history.
pub(crate) use mon_processing::internal_logs::{
    current_context, detail, initialize, observe, phase, report_error, runtime, transition,
    watch_engine, Context, LogService, Scope,
};
use mon_processing::internal_logs::{Page, Query};
use std::time::Duration;
use tauri::{Manager, WebviewWindow};

#[cfg(test)]
mod tests;

fn require_main(label: &str) -> Result<(), String> {
    if label == "main" {
        Ok(())
    } else {
        Err("内部ログはメイン画面だけで確認できます".into())
    }
}
#[tauri::command]
pub fn record_meeting_open_failure(
    window: WebviewWindow,
    meeting_id: String,
    step: String,
    message: String,
) -> Result<(), mon_contracts::AppError> {
    let result = (|| {
        require_main(window.label())?;
        if uuid::Uuid::parse_str(&meeting_id).is_err()
            || !matches!(
                step.as_str(),
                "subscribe_analysis_events"
                    | "get_analysis_flow"
                    | "flush_pending_transcript_edits"
                    | "get_meeting"
                    | "list_meetings"
            )
            || message.is_empty()
            || message.len() > 4096
        {
            return Err("会議を開く際の診断ログの対象または内容が不正です".into());
        }
        detail(
            Context {
                category: "meeting_open_diagnostics".into(),
                meeting_id: Some(meeting_id),
                operation_id: Some(step.clone()),
                ..Context::default()
            },
            "failed",
            "error",
            Duration::ZERO,
            &format!("{step}: {message}"),
        );
        Ok(())
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("record_meeting_open_failure", message)
    })
}

#[tauri::command]
pub fn record_background_read_failure(
    window: WebviewWindow,
    source: String,
    message: String,
) -> Result<(), mon_contracts::AppError> {
    let result = (|| {
        require_main(window.label())?;
        if !matches!(
            source.as_str(),
            "restore_labels"
                | "model_download_guidance"
                | "model_runtime_guidance"
                | "window_title"
                | "window_maximized"
                | "window_resize_subscription"
                | "window_focus_subscription"
                | "transcription_publication"
                | "audio_import_status"
                | "audio_import_subscription"
        ) || message.trim().is_empty()
            || message.len() > 4096
        {
            return Err("自動確認の診断ログの対象または内容が不正です".into());
        }
        detail(
            Context {
                category: "background_read".into(),
                operation_id: Some(source.clone()),
                ..Context::default()
            },
            "failed",
            "warn",
            Duration::ZERO,
            &format!("{source}: {message}"),
        );
        Ok(())
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("record_background_read_failure", message)
    })
}

#[tauri::command]
pub fn record_transcript_review(
    window: WebviewWindow,
    meeting_id: String,
    analysis_id: String,
    range_count: u32,
    unavailable_count: u32,
    unknown_count: u32,
) -> Result<(), mon_contracts::AppError> {
    let result = (|| {
        require_main(window.label())?;
        if uuid::Uuid::parse_str(&meeting_id).is_err()
            || uuid::Uuid::parse_str(&analysis_id).is_err()
            || !(1..=100_000).contains(&range_count)
            || unavailable_count.saturating_add(unknown_count) > range_count
        {
            return Err("文字起こしの要確認区間の診断対象または件数が不正です".into());
        }
        transition(
            Context {
                category: "transcription".into(),
                meeting_id: Some(meeting_id),
                operation_id: Some(analysis_id),
                ..Context::default()
            },
            "output",
            "warn",
            &format!(
                "文字起こし完了・要確認あり（{range_count}区間）: audio_unavailable={unavailable_count}, unknown_reason={unknown_count}"
            ),
        );
        Ok(())
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("record_transcript_review", message)
    })
}

#[tauri::command]
pub async fn get_internal_logs(
    window: WebviewWindow,
    query: Query,
) -> Result<Page, mon_contracts::AppError> {
    let result: Result<Page, String> = async move {
        require_main(window.label())?;
        query.validate()?;
        let service = window.state::<LogService>().inner().clone();
        tauri::async_runtime::spawn_blocking(move || service.query(query))
            .await
            .map_err(|e| e.to_string())?
    }
    .await;
    result.map_err(|message| mon_contracts::AppError::from_command("get_internal_logs", message))
}

pub(crate) fn job(job: &mon_core::job::JobSnapshot) {
    crate::job_history::analysis(job);
    mon_processing::internal_logs::job(job);
}
