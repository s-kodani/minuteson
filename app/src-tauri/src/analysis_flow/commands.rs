use crate::analysis_flow;
use crate::analysis_preparation;
use crate::analysis_worker::AnalysisController;
use crate::capture_test;
use crate::storage::{self, AnalysisPresentation, Storage};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[tauri::command]
pub(crate) async fn get_analysis_flow(
    window: WebviewWindow,
    meeting_id: String,
) -> Result<Option<storage::analysis_flows::AnalysisFlow>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_analysis_flow", move || {
        app.state::<Storage>().analysis_flow(&meeting_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_analysis_preparations(
    app: AppHandle,
) -> Result<Vec<analysis_preparation::Progress>, mon_contracts::AppError> {
    crate::command::blocking("get_analysis_preparations", move || {
        let mut entries = app.state::<Storage>().preparation_progress()?;
        for current in analysis_preparation::snapshot() {
            if let Some(saved) = entries
                .iter_mut()
                .find(|p| p.meeting_id == current.meeting_id)
            {
                let started = if saved.operation_id == current.operation_id {
                    saved.started_at_ms.min(current.started_at_ms)
                } else {
                    current.started_at_ms
                };
                let title = std::mem::take(&mut saved.meeting_title);
                *saved = current;
                saved.started_at_ms = started;
                saved.meeting_title = title;
            } else {
                entries.push(current);
            }
        }
        // 保存済みの工程は会議名と一緒に読んでいる。受付中だけの準備の分を読む。
        for p in entries.iter_mut().filter(|p| p.meeting_title.is_empty()) {
            p.meeting_title = app
                .state::<Storage>()
                .get_meeting(&p.meeting_id)?
                .map(|m| m.title)
                .unwrap_or_else(|| "会議音声".into());
        }
        Ok(entries)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_meeting_analysis_audio(
    window: WebviewWindow,
    meeting_id: String,
) -> Result<storage::RecordedAudioPlan, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_meeting_analysis_audio", move || {
        app.state::<Storage>()
            .recorded_analysis_input(&meeting_id)
            .map(|(source, _)| source)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_ready_analysis_flows(
    window: WebviewWindow,
) -> Result<Vec<storage::analysis_flows::AnalysisFlow>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_ready_analysis_flows", move || {
        app.state::<Storage>().ready_analysis_flows()
    })
    .await
}

/// 「話者分離を実行」。確認した本文と工程のままの場合だけ受け付ける。
#[tauri::command]
pub(crate) async fn separate_speakers(
    window: WebviewWindow,
    request: storage::analysis_flows::regeneration::SeparationRequest,
) -> Result<storage::analysis_flows::AnalysisFlow, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("separate_speakers", move || {
        // 受付中の進捗は画面側が「話者分離」として示すため、種別のない準備は登録しない。
        if let Some(flow) = app.state::<Storage>().separation_replay(&request)? {
            return Ok(flow);
        }
        let flow = AnalysisController::with_model_preparation(
            &app,
            None,
            &|| false,
            &Default::default(),
            |lease| {
                app.state::<capture_test::CaptureTests>().require_empty()?;
                analysis_flow::separate(&app.state::<Storage>(), &request, &|| lease.cancelled())
            },
        )?;
        let _ = app.emit("analysis-flow-changed", flow.clone());
        AnalysisController::kick(&app)?;
        Ok(flow)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_current_analysis(
    window: WebviewWindow,
    meeting_id: String,
) -> Result<Option<AnalysisPresentation>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_current_analysis", move || {
        app.state::<Storage>()
            .load_current_analysis_presentation(&meeting_id)
    })
    .await
}

/// 「再生成」「話者分離」の確認画面に使う。発言は読まない。
#[tauri::command]
pub(crate) async fn get_speakers_separated(
    window: WebviewWindow,
    meeting_id: String,
) -> Result<bool, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_speakers_separated", move || {
        app.state::<Storage>().speakers_separated(&meeting_id)
    })
    .await
}
