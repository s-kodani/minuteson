//! The desktop resolves the current catalog and the confirmed installed package.
use crate::model_download_recipe::RecipeExt;
use mon_models::license::LicenseReview;
use serde::Deserialize;
use tauri::{Manager, WebviewWindow};

pub(crate) use mon_models::license::{
    credit_notices, embedded_download_notice, official_summary, validate_download_policy,
    LicenseSummary,
};

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum LicenseTarget {
    Recipe(RecipeTarget),
    Package(PackageTarget),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct RecipeTarget {
    recipe_hash: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct PackageTarget {
    package_id: String,
    expected_review_hash: String,
}
#[tauri::command]
pub(crate) fn get_model_license_review(
    window: WebviewWindow,
    target: LicenseTarget,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = (|| {
        if window.label() != "main" {
            return Err("モデル利用条件はメイン画面で確認してください".into());
        }
        let review = match target {
            LicenseTarget::Recipe(target) => {
                if !mon_core::hash::is_sha256_hex(&target.recipe_hash) {
                    return Err("モデル定義のSHAが不正です".into());
                }
                let choice = crate::model_official_catalog::native_options(window.app_handle())?
                    .into_iter()
                    .find(|c| c.review.recipe_hash == target.recipe_hash)
                    .ok_or("このモデル定義は現在の公式カタログにありません")?;
                let recipe =
                    crate::model_download_recipe::Recipe::parse(choice.definition.as_bytes())?;
                LicenseReview::for_recipe(&recipe.manifest, target.recipe_hash)?
            }
            LicenseTarget::Package(target) => {
                if !mon_core::hash::is_sha256_hex(&target.expected_review_hash) {
                    return Err("モデル確認SHAが不正です".into());
                }
                let record = window
                    .state::<crate::Storage>()
                    .model_package_for_check(&target.package_id, &target.expected_review_hash)?;
                LicenseReview::for_package(
                    &record.manifest,
                    &crate::model_official_catalog::native_options(window.app_handle())?
                        .into_iter()
                        .map(|c| c.review.manifest)
                        .collect::<Vec<_>>(),
                    record.package_id,
                    record.review_hash,
                )?
            }
        };
        serde_json::to_value(review).map_err(|e| e.to_string())
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_model_license_review", message)
    })
}

#[cfg(test)]
mod tests;
