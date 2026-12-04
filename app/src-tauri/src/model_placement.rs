//! Manual placement is not runtime compatibility or AI readiness. All copying
//! is explicit, create-new-only, bound to a reviewed byte set and durable intent.
pub(crate) mod commands;
use crate::model_inspection::{self, PackageManifest, Report};
use crate::storage::Storage;
use mon_models::placement::canonical_id;
use mon_models::placement::files::{check_cancelled as check, copy_package};
pub(crate) use mon_models::placement::files::{fs, DirectoryIdentity};
#[cfg(test)]
pub(crate) use mon_models::placement::ModelFileIdentity;
pub(crate) use mon_models::placement::{CatalogEntry, PlacementReceipt, PlacementRecord};
use std::path::Path;

/// Storage root is intentionally separate from the OS app-data model root.
pub(crate) fn place(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    package_id: &str,
    expected_review_hash: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<PlacementReceipt, String> {
    place_with_manifest(
        storage,
        models_root,
        source,
        package_id,
        expected_review_hash,
        None,
        cancelled,
    )
}

pub(crate) fn place_with_manifest(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    package_id: &str,
    expected_review_hash: &str,
    manifest: Option<&PackageManifest>,
    cancelled: &impl Fn() -> bool,
) -> Result<PlacementReceipt, String> {
    {
        if !canonical_id(package_id) {
            return Err("モデル配置の操作IDが不正です".into());
        }
        check(cancelled)?;
        let report = match manifest {
            Some(declared) => model_inspection::inspect_declared(source, declared, cancelled)?,
            None => model_inspection::inspect(source, cancelled)?,
        };
        if report.review_hash != expected_review_hash {
            return Err(
                "検査後にモデル構成・ファイルが変更されています。再検査してください".into(),
            );
        }
        let record = PlacementRecord::from_report(package_id, &report);
        let manifest_bytes = manifest
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| e.to_string())?;
        place_reviewed_with_manifest(
            storage,
            models_root,
            source,
            &report,
            &record,
            manifest_bytes.as_deref(),
            cancelled,
            &|| Ok(()),
        )
    }
}

pub(crate) fn place_reviewed(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    report: &Report,
    record: &PlacementRecord,
    cancelled: &impl Fn() -> bool,
    verify_origin: &impl Fn() -> Result<(), String>,
) -> Result<PlacementReceipt, String> {
    place_reviewed_with_manifest(
        storage,
        models_root,
        source,
        report,
        record,
        None,
        cancelled,
        verify_origin,
    )
}

fn place_reviewed_with_manifest(
    storage: &Storage,
    models_root: &Path,
    source: &Path,
    report: &Report,
    record: &PlacementRecord,
    manifest_bytes: Option<&[u8]>,
    cancelled: &impl Fn() -> bool,
    verify_origin: &impl Fn() -> Result<(), String>,
) -> Result<PlacementReceipt, String> {
    let package_id = &record.package_id;
    record.validate()?;
    check(cancelled)?;
    verify_origin()?;
    if report.review_hash != record.review_hash
        || report.manifest != record.manifest
        || report.files != record.files
        || report.manifest_hash != record.source_manifest_hash
    {
        return Err("モデル配置の検査内容と由来が一致しません".into());
    }
    // Serialize/check limits before creating a package or writing DB intent.
    let json = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    if json.len() > 65_536 {
        return Err("配置記録が64KiBを超えています。構成や長いファイル名を見直してください".into());
    }
    let root = fs::Directory::root(models_root)?;
    let required = report
        .total_bytes
        .checked_add(65_536 + 16 * 1024 * 1024)
        .ok_or("モデル配置容量が範囲外です")?;
    if root.available()? < required {
        return Err("モデル管理領域の空き容量が不足しています".into());
    }
    check(cancelled)?;
    if let Some(saved) = storage.model_placement_receipt(record)? {
        // Lost-response retry never creates or overwrites another package.
        if saved.placement_recorded {
            root.verify()?;
            let existing = model_inspection::inspect(&root.path().join(package_id), cancelled)?;
            if existing.review_hash != record.review_hash {
                return Err("配置済みモデルが欠損・変更されています。既存物は保全します".into());
            }
            verify_origin()?;
            return Ok(saved);
        }
        return Err(
            "この操作は未完了です。途中配置を上書きせず、新しい取り込み操作で再試行してください"
                .into(),
        );
    }
    storage.begin_model_placement(record)?;
    let result = (|| {
        check(cancelled)?;
        // UUID directory is created after durable intent, never adopted.
        let destination = root.child(package_id, true)?;
        copy_package(source, report, &destination, manifest_bytes, cancelled)?;
        root.verify()?;
        destination.sync()?;
        let copied = model_inspection::inspect(destination.path(), cancelled)?;
        if copied.review_hash != record.review_hash {
            return Err("配置先の全ファイルが検査済み素材と一致しません".into());
        }
        check(cancelled)?;
        root.verify()?;
        destination.verify()?;
        verify_origin()?;
        storage.finish_model_placement(record)?;
        Ok(PlacementReceipt {
            package_id: package_id.clone(),
            review_hash: record.review_hash.clone(),
            total_bytes: report.total_bytes,
            placement_recorded: true,
            engine_compatibility: "not_verified".into(),
            ready: false,
        })
    })();
    if result.is_err() {
        // Keep partial files and foreign/unknown objects. No guessed cleanup,
        // chmod of existing entries, recursive deletion, or automatic retry.
        if let Err(error) = storage.interrupt_model_placement(record) {
            return Err(format!(
                "配置失敗後の未完了記録を確定できません。再起動して確認してください: {error}"
            ));
        }
    }
    result
}

#[cfg(all(test, unix))]
mod tests;
