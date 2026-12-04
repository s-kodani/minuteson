//! Freezes file identities and managed model selections for an analysis flow.
use crate::storage::{analysis_flows::plan::Plan, model_profiles::jobs::Execution, Storage};
use mon_models::engine::{asr::AsrConfig, sherpa::CaptureMode};
use mon_native::file_verification::{verification, Fingerprint};

pub fn prepare(
    storage: &Storage,
    profile: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<Plan, String> {
    let verification = verification::Scope::join_or_enter(true)?;
    let w = storage.analysis_preferences()?.payload;
    let d = storage.diarization_preferences()?.payload;
    let (w, d) = match profile {
        "standard" => (w.standard, d.standard),
        "high_accuracy" => (w.high_accuracy, d.high_accuracy),
        _ => return Err("未対応の解析プロファイルです".into()),
    };
    // Empty defaults mean no model has been selected. Explain the actionable
    // prerequisite before fingerprinting paths; configured models still pass
    // all identity, file, compatibility and managed-selection verification.
    if w.executable_path.is_empty() || w.model_path.is_empty() {
        return Err("文字起こしモデルが未導入です。設定のローカルAIでモデルを選び、ダウンロードして使用してください。保存済み音声は保持しています".into());
    }
    if d.executable_path.is_empty()
        || d.segmentation_model_path.is_empty()
        || d.embedding_model_path.is_empty()
    {
        return Err("話者分離モデルが未導入です。設定のローカルAIでモデルを選び、ダウンロードして使用してください。保存済み音声は保持しています".into());
    }
    let capture = |path: &str| Fingerprint::capture_retained(std::path::Path::new(path), cancelled);
    let whisper = AsrConfig {
        executable: capture(&w.executable_path)?,
        model: capture(&w.model_path)?,
        vad_model: w.vad_model_path.as_deref().map(capture).transpose()?,
        vad_options: w.vad_options,
        threads: w.threads,
        use_gpu: w.use_gpu,
        backend: w
            .backend
            .as_ref()
            .map(|b| b.capture(cancelled))
            .transpose()?,
    };
    let sherpa = d.capture(CaptureMode::Retained, cancelled)?;
    whisper.verify(cancelled)?;
    sherpa.verify(cancelled)?;
    let whisper_managed =
        storage.prepare_model_selection(profile, Execution::Asr(&whisper), cancelled)?;
    let sherpa_managed =
        storage.prepare_model_selection(profile, Execution::Sherpa(&sherpa), cancelled)?;
    verification.finish(cancelled)?;
    Ok(Plan {
        schema_version: 1,
        profile: profile.into(),
        whisper,
        sherpa,
        whisper_managed,
        sherpa_managed,
        replacement: None,
        speaker_counts: vec![],
        speaker_counts_manifest: None,
    })
}
