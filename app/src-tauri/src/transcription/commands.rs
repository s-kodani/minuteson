use crate::analysis_preparation;
use crate::analysis_worker::AnalysisController;
use crate::capture_test;
use crate::internal_logs;
use crate::speaker_completion;
use crate::storage::{self, Storage, TranscriptDraft, TranscriptDraftPayload};
use crate::transcription;
use tauri::{Emitter, Manager, State, WebviewWindow};

#[tauri::command]
pub(crate) fn get_asr_preferences(
    window: WebviewWindow,
) -> Result<storage::PreferencesSnapshot, mon_contracts::AppError> {
    let result: Result<storage::PreferencesSnapshot, String> =
        (|| window.state::<Storage>().analysis_preferences())();
    result.map_err(|message| mon_contracts::AppError::from_command("get_asr_preferences", message))
}

#[tauri::command]
pub(crate) fn get_asr_backends(
) -> Result<Vec<transcription::asr::Descriptor>, mon_contracts::AppError> {
    let result: Result<Vec<transcription::asr::Descriptor>, String> =
        Ok(transcription::asr::registry()
            .iter()
            .map(|a| a.descriptor())
            .collect());
    result.map_err(|message| mon_contracts::AppError::from_command("get_asr_backends", message))
}

#[tauri::command]
pub(crate) async fn get_transcription_regeneration_target(
    window: WebviewWindow,
    meeting_id: String,
) -> Result<storage::analysis_flows::regeneration::Admission, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_transcription_regeneration_target", move || {
        app.state::<Storage>().regeneration_admission(&meeting_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn regenerate_transcription(
    window: WebviewWindow,
    request: storage::analysis_flows::regeneration::Request,
) -> Result<storage::analysis_flows::AnalysisFlow, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("regenerate_transcription", move || {
        let _preparing = analysis_preparation::begin(&request.meeting_id, &request.operation_id);
        if let Some(flow) = app.state::<Storage>().regeneration_replay(&request)? {
            return Ok(flow);
        }
        let flow = AnalysisController::with_model_preparation(&app, None, &|| false, |lease| {
            app.state::<capture_test::CaptureTests>().require_empty()?;
            crate::analysis_flow::regenerate(&app.state::<Storage>(), &request, &|| {
                lease.cancelled()
            })
        })?;
        let _ = app.emit("analysis-flow-changed", flow.clone());
        Ok(flow)
    })
    .await
}

#[tauri::command]
pub(crate) async fn publish_regenerated_transcription(
    window: WebviewWindow,
    meeting_id: String,
    flow_id: String,
    expected_lock_version: i64,
    confirmed_target: Option<storage::analysis_flows::regeneration::Target>,
) -> Result<storage::analysis_flows::regeneration::Publication, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("publish_regenerated_transcription", move || {
        let storage = app.state::<Storage>();
        let result = storage.publish_regenerated_flow(
            &meeting_id,
            &flow_id,
            expected_lock_version,
            confirmed_target.as_ref(),
            || crate::analysis_flow::prepare_followup(&storage),
        );
        if let Ok(Some(flow)) = app.state::<Storage>().analysis_flow(&meeting_id) {
            let _ = app.emit("analysis-flow-changed", flow);
        }
        if matches!(
            &result,
            Ok(storage::analysis_flows::regeneration::Publication::Published { .. })
        ) {
            if let Err(error) =
                speaker_completion::after_analysis(&app.state::<Storage>(), &meeting_id)
            {
                internal_logs::report_error("voice_matching", &error);
            }
            let _ = AnalysisController::kick(&app);
        }
        result
    })
    .await
}

#[tauri::command]
pub(crate) async fn consolidate_transcript(
    window: WebviewWindow,
    request: storage::transcript_consolidation::Request,
) -> Result<storage::transcript_consolidation::Reply, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("consolidate_transcript", move || {
        let result = app.state::<Storage>().consolidate_transcript(&request);
        // 置き換わった文字起こしの中身を、裏で消す。
        if result.as_ref().is_ok_and(|reply| reply.changed) {
            let _ = AnalysisController::kick(&app);
        }
        result
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_transcript_draft(
    window: WebviewWindow,
    meeting_id: String,
) -> Result<Option<TranscriptDraft>, mon_contracts::AppError> {
    let app = window.app_handle().clone();
    crate::command::blocking("get_transcript_draft", move || {
        app.state::<Storage>().load_transcript_draft(&meeting_id)
    })
    .await
}

#[tauri::command]
pub(crate) fn begin_transcript_draft(
    storage: State<'_, Storage>,
    meeting_id: String,
    analysis_id: String,
) -> Result<TranscriptDraft, mon_contracts::AppError> {
    let result: Result<TranscriptDraft, String> =
        (|| storage.create_transcript_draft(&meeting_id, &analysis_id))();
    result
        .map_err(|message| mon_contracts::AppError::from_command("begin_transcript_draft", message))
}

#[tauri::command]
pub(crate) fn save_transcript_draft(
    storage: State<'_, Storage>,
    draft_id: String,
    expected_lock_version: i64,
    payload: TranscriptDraftPayload,
) -> Result<TranscriptDraft, mon_contracts::AppError> {
    let result: Result<TranscriptDraft, String> =
        (|| storage.save_transcript_draft(&draft_id, expected_lock_version, payload))();
    result
        .map_err(|message| mon_contracts::AppError::from_command("save_transcript_draft", message))
}
