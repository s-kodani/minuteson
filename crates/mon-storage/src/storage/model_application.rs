//! Applying a trialled model to a profile. No engine execution: preview and
//! apply both re-read the latest successful trial, the current model files and
//! the trial artifacts before touching preferences.
use super::{
    model_profiles::{ApplyPreview, ProfileName, ProfileView},
    Storage,
};
use mon_models::engine::vad::VadOptions;
use std::path::Path;

#[cfg(any(test, feature = "test-support"))]
pub fn preview(
    storage: &Storage,
    models_root: &Path,
    name: ProfileName,
    package: &str,
    review: &str,
    check: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<ApplyPreview, String> {
    preview_with_threads(
        storage,
        models_root,
        name,
        package,
        review,
        check,
        None,
        cancelled,
    )
}

#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::too_many_arguments)]
pub fn preview_with_threads(
    storage: &Storage,
    models_root: &Path,
    name: ProfileName,
    package: &str,
    review: &str,
    check: &str,
    diarization_threads: Option<u32>,
    cancelled: &impl Fn() -> bool,
) -> Result<ApplyPreview, String> {
    preview_with_tuning(
        storage,
        models_root,
        name,
        package,
        review,
        check,
        diarization_threads,
        None,
        cancelled,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn preview_with_tuning(
    storage: &Storage,
    models_root: &Path,
    name: ProfileName,
    package: &str,
    review: &str,
    check: &str,
    diarization_threads: Option<u32>,
    diarization_cluster_threshold_milli: Option<u32>,
    cancelled: &impl Fn() -> bool,
) -> Result<ApplyPreview, String> {
    preview_with_vad(
        storage,
        models_root,
        name,
        package,
        review,
        check,
        diarization_threads,
        diarization_cluster_threshold_milli,
        None,
        cancelled,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn preview_with_vad(
    storage: &Storage,
    models_root: &Path,
    name: ProfileName,
    package: &str,
    review: &str,
    check: &str,
    diarization_threads: Option<u32>,
    diarization_cluster_threshold_milli: Option<u32>,
    whisper_vad_options: Option<VadOptions>,
    cancelled: &impl Fn() -> bool,
) -> Result<ApplyPreview, String> {
    let (record, directory) =
        storage.verify_model_check_success(models_root, check, package, review, cancelled)?;
    let result = storage.preview_model_profile_with_vad(
        name,
        &record,
        &directory,
        check,
        diarization_threads,
        diarization_cluster_threshold_milli,
        whisper_vad_options,
    )?;
    if cancelled() {
        return Err("モデル適用の事前確認を取り消しました".into());
    }
    Ok(result)
}
pub fn apply(
    storage: &Storage,
    models_root: &Path,
    operation: &str,
    preview: &ApplyPreview,
    cancelled: &impl Fn() -> bool,
) -> Result<ProfileView, String> {
    let (record, directory) = storage.verify_model_check_success(
        models_root,
        &preview.check_operation_id,
        &preview.package_id,
        &preview.review_hash,
        cancelled,
    )?;
    storage.apply_model_profile(operation, preview, &record, &directory, cancelled)
}
