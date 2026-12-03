//! Report construction for a read-only inspection. The caller verifies the
//! observed bytes and their file identity before using the report.
use mon_contracts::{PackageFile, PackageManifest, Role};
use serde::{Deserialize, Serialize};

pub const MAX_MANIFEST: usize = 65_536;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub struct FileReport {
    pub relative_path: String,
    pub role: Role,
    pub actual_size: u64,
    pub actual_hash: String,
    pub expected_size_checked: bool,
    pub expected_hash_checked: bool,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub manifest: PackageManifest,
    pub manifest_hash: String,
    pub files: Vec<FileReport>,
    pub total_bytes: u64,
    pub review_hash: String,
    // Hash consistency and a declared target do not prove binary/model loading,
    // publisher authenticity, redistribution rights, performance, or quality.
    pub engine_compatibility: &'static str,
    pub publisher_authenticity: &'static str,
    pub installed: bool,
    pub ready: bool,
}

impl Report {
    pub fn from_verified_files(
        manifest: PackageManifest,
        manifest_bytes: &[u8],
        files: Vec<FileReport>,
        total_bytes: u64,
    ) -> Result<Self, String> {
        let manifest_hash = mon_core::hash::sha256_hex(manifest_bytes);
        let review_hash = review_hash(&manifest, &manifest_hash, &files)?;
        Ok(Self {
            manifest,
            manifest_hash,
            files,
            total_bytes,
            review_hash,
            engine_compatibility: "not_verified",
            publisher_authenticity: "not_verified",
            installed: false,
            ready: false,
        })
    }
}

pub fn decode_manifest(bytes: &[u8]) -> Result<PackageManifest, String> {
    if bytes.len() > MAX_MANIFEST {
        return Err("モデルmanifestは64KiB以内です".into());
    }
    serde_json::from_slice(bytes).map_err(|e| format!("モデルmanifestを読めません: {e}"))
}

pub fn check_file_size(entry: &PackageFile, size: u64) -> Result<(), String> {
    if size == 0 || size > i64::MAX as u64 || entry.expected_size.is_some_and(|n| n != size) {
        return Err(format!(
            "モデルファイルの容量が一致しません: {}",
            entry.relative_path
        ));
    }
    Ok(())
}

impl FileReport {
    pub fn from_observation(
        entry: &PackageFile,
        size: u64,
        actual_hash: String,
    ) -> Result<Self, String> {
        if entry
            .expected_hash
            .as_ref()
            .is_some_and(|h| *h != actual_hash)
        {
            return Err(format!(
                "モデルファイルのSHA・容量が一致しません: {}",
                entry.relative_path
            ));
        }
        Ok(Self {
            relative_path: entry.relative_path.clone(),
            role: entry.role,
            actual_size: size,
            actual_hash,
            expected_size_checked: entry.expected_size.is_some(),
            expected_hash_checked: entry.expected_hash.is_some(),
        })
    }
}

// Binds consent to every observed byte, even without publisher hashes. It does
// not authenticate a publisher or authorize executing any imported binary.
pub fn review_hash(
    manifest: &PackageManifest,
    manifest_hash: &str,
    files: &[FileReport],
) -> Result<String, String> {
    let bytes =
        serde_json::to_vec(&(1_u32, manifest, manifest_hash, files)).map_err(|e| e.to_string())?;
    Ok(mon_core::hash::sha256_hex(bytes))
}
