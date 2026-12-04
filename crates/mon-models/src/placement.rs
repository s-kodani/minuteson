//! Saved evidence of a reviewed model placement.
use crate::inspection::{self, FileReport, Report};
use crate::manifest::PackageManifestExt;
use crate::recipe::DownloadOrigin;
use mon_contracts::{PackageManifest, Target};
use serde::{Deserialize, Serialize};

#[cfg(any(unix, windows))]
pub mod files;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacementReceipt {
    pub package_id: String,
    pub review_hash: String,
    pub total_bytes: u64,
    pub placement_recorded: bool,
    pub engine_compatibility: String,
    pub ready: bool,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub package_id: String,
    pub source_type: String,
    pub download: Option<DownloadIdentity>,
    pub model_name: String,
    pub model_version: String,
    pub quantization: Option<String>,
    pub model_files: Vec<ModelFileIdentity>,
    pub engine: String,
    pub engine_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    pub total_bytes: u64,
    pub placement_recorded: bool,
    pub body_removed: bool,
    pub cleanup_pending: bool,
    pub ready: bool,
    pub review_hash: String,
    pub compatibility: Option<crate::compatibility::CheckSummary>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFileIdentity {
    pub role: mon_contracts::Role,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadIdentity {
    pub operation_id: String,
    pub recipe_hash: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PlacementRecord {
    pub schema_version: u32,
    pub package_id: String,
    pub manifest: PackageManifest,
    pub source_manifest_hash: String,
    pub review_hash: String,
    pub files: Vec<FileReport>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub download: Option<DownloadOrigin>,
}
impl PlacementRecord {
    pub fn validate(&self) -> Result<(), String> {
        self.validate_for(Target::current()?)
    }
    // Historical provenance can be decoded on a different supported host.
    // This does not grant permission to execute that host's package here.
    pub fn validate_portable(&self) -> Result<(), String> {
        self.validate_for(self.manifest.target)
    }
    fn validate_for(&self, target: Target) -> Result<(), String> {
        if !canonical_id(&self.package_id) {
            return Err("モデル配置記録の形式版・操作IDが不正です".into());
        }
        self.manifest.validate(target)?;
        if self.schema_version != 3 {
            return Err("モデル配置記録の形式版が未対応です".into());
        }
        if let Some(origin) = &self.download {
            origin.validate(&self.manifest, &self.source_manifest_hash)?;
        }
        if self.source_manifest_hash.len() != 64
            || !self
                .source_manifest_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.files.len() != self.manifest.files.len()
            || inspection::review_hash(&self.manifest, &self.source_manifest_hash, &self.files)?
                != self.review_hash
        {
            return Err("モデル配置記録と確認済みファイルの証拠が一致しません".into());
        }
        for (declared, actual) in self.manifest.files.iter().zip(&self.files) {
            if declared.relative_path != actual.relative_path
                || declared.role != actual.role
                || actual.actual_size == 0
                || actual.actual_size > i64::MAX as u64
                || actual.actual_hash.len() != 64
                || !actual
                    .actual_hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || declared
                    .expected_size
                    .is_some_and(|n| n != actual.actual_size)
                || declared
                    .expected_hash
                    .as_ref()
                    .is_some_and(|h| h != &actual.actual_hash)
                || actual.expected_size_checked != declared.expected_size.is_some()
                || actual.expected_hash_checked != declared.expected_hash.is_some()
            {
                return Err("モデル配置記録の名前・役割・容量・SHAが一致しません".into());
            }
        }
        Ok(())
    }
    pub fn from_report(package_id: &str, report: &Report) -> Self {
        Self {
            schema_version: 3,
            package_id: package_id.into(),
            manifest: report.manifest.clone(),
            source_manifest_hash: report.manifest_hash.clone(),
            review_hash: report.review_hash.clone(),
            files: report.files.clone(),
            download: None,
        }
    }
    pub fn downloaded(
        package_id: &str,
        report: &Report,
        origin: DownloadOrigin,
    ) -> Result<Self, String> {
        let mut record = Self::from_report(package_id, report);
        record.download = Some(origin);
        record.validate()?;
        Ok(record)
    }
    pub fn source_type(&self) -> &'static str {
        if self.download.is_some() {
            "download"
        } else {
            "manual_import"
        }
    }
}
pub fn canonical_id(text: &str) -> bool {
    uuid::Uuid::parse_str(text).is_ok_and(|id| id.to_string() == text)
}

#[cfg(test)]
mod tests {
    use super::PlacementRecord;
    use serde_json::json;

    #[test]
    fn placement_requires_an_explicit_download_field() {
        let mut value = json!({
            "schemaVersion": 3,
            "packageId": "fixture",
            "manifest": {
                "schemaVersion": 1,
                "engine": "whisper.cpp",
                "engineVersion": "fixture",
                "modelName": "fixture",
                "modelVersion": "fixture",
                "licenseRef": "fixture",
                "target": "macos_aarch64",
                "files": [],
            },
            "sourceManifestHash": "fixture",
            "reviewHash": "fixture",
            "files": [],
            "download": null,
        });
        let record: PlacementRecord = serde_json::from_value(value.clone()).unwrap();
        assert!(record.download.is_none());
        assert!(serde_json::to_value(record).unwrap()["download"].is_null());
        value.as_object_mut().unwrap().remove("download");
        assert!(serde_json::from_value::<PlacementRecord>(value).is_err());
    }
}
