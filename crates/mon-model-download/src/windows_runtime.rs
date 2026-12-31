//! Fixed Windows runtime resources. Only recipes shipped with this app may
//! reference the private runtime URI; callers cannot select arbitrary files.
use crate::model_download_recipe::RecipeReviewExt;
use crate::{
    model_download_recipe::{Recipe, BUNDLED_WINDOWS},
    model_inspection::Source,
};
use std::{io::Read, path::Path};
pub fn catalog(root: &Path) -> Result<Vec<u8>, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut source = Source::open_bundled(&root, "catalog.json")?;
    let mut bytes = Vec::new();
    (&mut source.file)
        .take(512 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.is_empty() || bytes.len() > 512 * 1024 {
        return Err("Windowsモデル一覧の容量が不正です".into());
    }
    source.verify()?;
    Ok(bytes)
}
pub fn validate_recipe(root: &Path, recipe: &Recipe) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    struct Choice {
        recipe: Recipe,
    }
    let choices: Vec<Choice> =
        serde_json::from_slice(&catalog(root)?).map_err(|e| e.to_string())?;
    if !choices.iter().any(|c| c.recipe == *recipe) {
        return Err("アプリ同梱のWindowsモデル定義と一致しません".into());
    }
    recipe.review()?;
    Ok(())
}
/// The runtime archive the app carries. It is checked while it is extracted.
pub fn open_archive(root: &Path) -> Result<Source, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    Source::open_bundled(&root, "runtime.tar")
}
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
pub(crate) const URI: &str = BUNDLED_WINDOWS;
