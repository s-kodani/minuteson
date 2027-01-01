use crate::model_placement;
use crate::storage::Storage;
use tauri::{AppHandle, Manager};

#[tauri::command]
pub(crate) async fn get_model_placements(
    app: AppHandle,
) -> Result<Vec<model_placement::CatalogEntry>, mon_contracts::AppError> {
    crate::command::blocking("get_model_placements", move || {
        app.state::<Storage>().list_model_placements()
    })
    .await
}
