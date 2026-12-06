//! Review of a download recipe includes an upper bound on the eventual placement record.
use crate::package::PackageManifest;
use crate::recipe::{DownloadSource, Recipe, RecipeExt};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub recipe_hash: String,
    pub manifest: PackageManifest,
    pub sources: Vec<DownloadSource>,
    pub total_bytes: u64,
    pub recipe_schema_version: u32,
    pub download_bytes: u64,
    pub archive_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundled_bytes: Option<u64>,
    pub publisher_authenticity: &'static str,
    pub installed: bool,
    pub ready: bool,
}
pub trait RecipeReviewExt {
    fn review(&self) -> Result<Review, String>;
}

impl RecipeReviewExt for Recipe {
    fn review(&self) -> Result<Review, String> {
        self.validate()?;
        ensure_placement_record_fits(self)?;
        Ok(Review {
            recipe_hash: self.hash()?,
            manifest: self.manifest.clone(),
            sources: self.sources.clone(),
            total_bytes: self.validate()?,
            recipe_schema_version: self.schema_version,
            download_bytes: self.transfer_bytes()?,
            archive_bytes: self.archive_bytes()?,
            bundled_bytes: self
                .has_bundled()
                .then(|| self.bundled_bytes())
                .transpose()?,
            publisher_authenticity: "not_verified",
            installed: false,
            ready: false,
        })
    }
}

fn ensure_placement_record_fits(recipe: &Recipe) -> Result<(), String> {
    // Expected metadata for a byte-size budget ONLY, never observed file
    // evidence, a stored intent, a download receipt or execution permission.
    let manifest_hash = mon_core::hash::sha256_hex(
        serde_json::to_vec(&recipe.manifest).map_err(|e| e.to_string())?,
    );
    let files = recipe
        .manifest
        .files
        .iter()
        .map(|file| crate::package::FileReport {
            relative_path: file.relative_path.clone(),
            role: file.role,
            actual_size: file.expected_size.unwrap(),
            actual_hash: file.expected_hash.clone().unwrap(),
            expected_size_checked: true,
            expected_hash_checked: true,
        })
        .collect::<Vec<_>>();
    let report = crate::package::Report {
        review_hash: crate::package::review_hash(&recipe.manifest, &manifest_hash, &files)?,
        manifest: recipe.manifest.clone(),
        manifest_hash,
        files,
        total_bytes: 0,
        engine_compatibility: "not_verified",
        publisher_authenticity: "not_verified",
        installed: false,
        ready: false,
    };
    let placeholder = uuid::Uuid::nil().to_string();
    let record = crate::placement::PlacementRecord::downloaded(
        &placeholder,
        &report,
        recipe.origin(&placeholder)?,
    )?;
    if serde_json::to_vec(&record)
        .map_err(|e| e.to_string())?
        .len()
        > 65_536
    {
        return Err(
            "将来の配置記録が64KiBを超えます。取得前に構成・長いパスやURLを見直してください".into(),
        );
    }
    Ok(())
}
