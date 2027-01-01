//! Main-window boundary. Every filesystem writer/reader holds the shared model
//! preparation lease until child teardown and durable IO have actually ended.
use crate::model_download_recipe::{RecipeExt, RecipeReviewExt};
use crate::{model_download_recipe::Recipe, model_inspection::Inspector, Storage};
use mon_core::hash::is_sha256_hex;
use mon_history::Stopped;
use serde::Serialize;
use std::cell::Cell;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager, WebviewWindow};

fn id(value: &str) -> Result<(), String> {
    if uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value) {
        Ok(())
    } else {
        Err("モデル操作IDが不正です".into())
    }
}
fn binding(operation: &str, recipe_hash: &str) -> Result<(), String> {
    id(operation)?;
    if is_sha256_hex(recipe_hash) {
        Ok(())
    } else {
        Err("確認した定義のSHAが不正です".into())
    }
}
fn json(value: impl Serialize) -> Result<serde_json::Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

async fn prepare<F>(
    window: WebviewWindow,
    token: String,
    work: F,
) -> Result<serde_json::Value, String>
where
    F: FnOnce(
            &tauri::AppHandle,
            &dyn Fn() -> bool,
            &dyn Fn() -> Stopped,
        ) -> Result<serde_json::Value, String>
        + Send
        + 'static,
{
    let guard = window.state::<Inspector>().begin(&token)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::AnalysisController::with_model_preparation(
            &app,
            Some(&token),
            &|| guard.cancelled(),
            &Default::default(),
            |lease| {
                work(&app, &|| guard.cancelled() || lease.cancelled(), &|| {
                    Stopped {
                        by_user: guard.cancelled(),
                        by_app: lease.cancelled(),
                    }
                })
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn start_model_download(
    window: WebviewWindow,
    token: String,
    history_operation_id: Option<String>,
    definition: String,
    expected_recipe_hash: String,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = async move {
        binding(&token, &expected_recipe_hash)?;
        let recipe = Recipe::parse(definition.as_bytes())?;
        if recipe.review()?.recipe_hash != expected_recipe_hash {
            return Err("確認した取得定義と一致しません".into());
        }
        crate::model_license::validate_download_policy(&recipe.manifest)?;
        let guard = window.state::<Inspector>().begin(&token)?;
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::AnalysisController::with_model_download(&app, &token, &|| guard.cancelled(), |lease| {
                let paused_time = Cell::new(Duration::ZERO);
                let paused = |paused| {
                    let _ = app.emit_to("main", "model-download-paused", serde_json::json!({
                        "operationId": token, "recipeHash": expected_recipe_hash, "paused": paused,
                    }));
                };
                let checkpoint = || {
                    if !lease.recording_requested() {
                        return guard.cancelled() || lease.cancelled();
                    }
                    let started = Instant::now();
                    let cancelled = lease.download_checkpoint(&|| guard.cancelled(), &paused);
                    paused_time.set(paused_time.get() + started.elapsed());
                    cancelled
                };
                let control = crate::model_download::DownloadControl {
                    cancelled: &|| guard.cancelled() || lease.cancelled(),
                    pause_requested: &|| lease.recording_requested(),
                    checkpoint: &checkpoint,
                    paused_time: &|| paused_time.get(),
                };
                if checkpoint() {
                    return Err("モデルの取得を中断しました".into());
                }
                let stopped = || Stopped {
                    by_user: guard.cancelled(),
                    by_app: lease.cancelled(),
                };
                crate::job_history::model_stage(history_operation_id.as_deref(), &recipe.manifest.model_name, false, stopped, || {
                    let root = app.path().app_data_dir().map_err(|e| e.to_string())?.join(mon_native::layout::MODEL_DOWNLOADS);
                    // 同梱素材から取り出すファイルがあるのは Windows だけ。
                    let bundled = app.path().resource_dir().map_err(|e| e.to_string())?
                        .join("windows-runtime");
                    let storage = app.state::<Storage>();
                    let reuse_root = storage.native_models_root()?;
                    let reusable = storage.list_model_placements()?;
                    let mut last = None::<(Instant, u64)>;
                    let receipt = crate::model_download::download_platform_with_control(
                        &root, &bundled, Some((reuse_root, &reusable)), &token, &recipe,
                        &expected_recipe_hash, &control, &mut |received, total| {
                            let reset = last.is_some_and(|(_, previous)| received < previous);
                            if reset || received == 0 || received == total
                                || last.is_none_or(|(time, _)| time.elapsed() >= Duration::from_millis(200))
                            {
                                last = Some((Instant::now(), received));
                                let _ = app.emit_to("main", "model-download-progress", serde_json::json!({
                                    "operationId": token, "recipeHash": expected_recipe_hash,
                                    "receivedBytes": received, "totalBytes": total, "reset": reset,
                                }));
                            }
                        },
                    )?;
                    json(receipt)
                })
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    result.map_err(|message| mon_contracts::AppError::from_command("start_model_download", message))
}

#[tauri::command]
pub(crate) fn get_model_download_lifetime(
    window: WebviewWindow,
    token: String,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = (|| {
        let (active, cancelled) = window.state::<Inspector>().status(&token)?;
        // Inactive alone does not mean a delayed start IPC cannot arrive. Recovery
        // first cancels this exact token and checks its retained tombstone.
        Ok(serde_json::json!({"active": active, "cancelled": cancelled}))
    })();
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_model_download_lifetime", message)
    })
}

#[tauri::command]
pub(crate) async fn get_model_download_catalog(
    window: WebviewWindow,
    token: String,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = async move {
        id(&token)?;

        {
            prepare(window, token, move |app, cancelled, _| {
                let root = app
                    .path()
                    .app_data_dir()
                    .map_err(|e| e.to_string())?
                    .join(mon_native::layout::MODEL_DOWNLOADS);
                json(crate::model_download::catalog::catalog(&root, &|| {
                    cancelled()
                })?)
            })
            .await
        }
    }
    .await;
    result.map_err(|message| {
        mon_contracts::AppError::from_command("get_model_download_catalog", message)
    })
}

#[tauri::command]
pub(crate) async fn read_model_download(
    window: WebviewWindow,
    token: String,
    download_id: String,
    expected_recipe_hash: String,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = async move {
        binding(&download_id, &expected_recipe_hash)?;
        if window.state::<Inspector>().status(&download_id)?.0 {
            return Err("元の取得処理の停止完了を待ってください".into());
        }

        {
            prepare(window, token, move |app, cancelled, _| {
                let root = app
                    .path()
                    .app_data_dir()
                    .map_err(|e| e.to_string())?
                    .join(mon_native::layout::MODEL_DOWNLOADS);
                json(crate::model_download::readback(
                    &root,
                    &download_id,
                    &expected_recipe_hash,
                    &|| cancelled(),
                )?)
            })
            .await
        }
    }
    .await;
    result.map_err(|message| mon_contracts::AppError::from_command("read_model_download", message))
}

#[tauri::command]
pub(crate) async fn place_downloaded_model(
    window: WebviewWindow,
    token: String,
    history_operation_id: Option<String>,
    package_id: Option<String>,
    download_id: String,
    expected_recipe_hash: String,
    expected_review_hash: String,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    let result: Result<serde_json::Value, String> = async move {
        binding(&download_id, &expected_recipe_hash)?;
        if !is_sha256_hex(&expected_review_hash) {
            return Err("素材の確認SHAが不正です".into());
        }

        {
            let package = package_id.unwrap_or_else(|| token.clone());
            id(&package)?;
            let progress_token = token.clone();
            prepare(window, token, move |app, cancelled, stopped| {
                crate::job_history::model_stage(history_operation_id.as_deref(), "", false, stopped, || {
                let root = app.path().app_data_dir().map_err(|e| e.to_string())?;
                json(crate::model_download::place_with_progress(
                    &app.state::<Storage>(),
                    app.state::<Storage>().native_models_root()?,
                    &root.join(mon_native::layout::MODEL_DOWNLOADS),
                    &download_id,
                    &expected_recipe_hash,
                    &package,
                    &expected_review_hash,
                    &|| cancelled(),
                    &|| { let _ = app.emit("model-placement-progress", serde_json::json!({"operationId": progress_token, "recipeHash": expected_recipe_hash, "phase": "verifying"})); },
                )?)
                })
            })
            .await
        }
    }
    .await;
    result
        .map_err(|message| mon_contracts::AppError::from_command("place_downloaded_model", message))
}

#[tauri::command]
pub(crate) async fn get_downloaded_model_placement_result(
    window: WebviewWindow,
    package_id: String,
    token: Option<String>,
    download_id: String,
    expected_recipe_hash: String,
    expected_review_hash: String,
) -> Result<serde_json::Value, mon_contracts::AppError> {
    crate::command::blocking("get_downloaded_model_placement_result", move || {
        id(&package_id)?;
        binding(&download_id, &expected_recipe_hash)?;
        if !is_sha256_hex(&expected_review_hash) {
            return Err("素材の確認SHAが不正です".into());
        }
        // Observe lifetime BEFORE the DB read: seeing active=false cannot race a
        // pre-existing worker's later commit. Cancellation tombstone fences late IPC.
        let (active, cancelled) = window
            .state::<Inspector>()
            .status(token.as_deref().unwrap_or(&package_id))?;
        let receipt = window.state::<Storage>().downloaded_placement_result(
            &package_id,
            &download_id,
            &expected_recipe_hash,
            &expected_review_hash,
        )?;
        Ok(serde_json::json!({"active": active, "cancelled": cancelled, "receipt": receipt}))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binding_rejects_noncanonical_operation_and_hash_before_any_io() {
        let operation = uuid::Uuid::new_v4().to_string();
        assert!(binding(&operation, &"a".repeat(64)).is_ok());
        for value in ["../models", "", &operation.to_uppercase()] {
            assert!(binding(value, &"a".repeat(64)).is_err());
        }
        for value in ["", &"a".repeat(63), &"A".repeat(64), &"g".repeat(64)] {
            assert!(binding(&operation, value).is_err());
        }
    }
}
