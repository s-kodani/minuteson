//! Portable download provenance. Validation is not publisher authentication or
//! permission to download/execute on the current host.
use crate::manifest::{relative, PackageManifestExt};
use mon_contracts::{Engine, PackageManifest, Role, Target};
use serde::{Deserialize, Serialize};

pub const MAX_RECIPE: usize = 65_536;
pub const MAX_TOTAL: u64 = 32 * 1024 * 1024 * 1024;
// An identifier, never a user-selected local path. Resolution happens only at
// the native acquisition boundary against the app's own resource directory.
pub const BUNDLED_WHISPER: &str = "mon-bundled://whisper-v1.9.4/whisper-runtime.tar";
pub const BUNDLED_ASR: &str = "mon-bundled://asr-v1/asr-runtime.tar";
pub const BUNDLED_WINDOWS: &str = "mon-bundled://windows-runtime-v1/runtime.tar";
pub fn is_bundled(url: &str) -> bool {
    matches!(url, BUNDLED_WHISPER | BUNDLED_ASR | BUNDLED_WINDOWS)
}

pub use mon_contracts::{ArchiveMember, DownloadSource, Recipe};
pub trait RecipeExt: Sized {
    fn parse(bytes: &[u8]) -> Result<Self, String>;
    fn bytes(&self) -> Result<Vec<u8>, String>;
    fn hash(&self) -> Result<String, String>;
    fn validate(&self) -> Result<u64, String>;
    fn validate_for(&self, target: Target) -> Result<u64, String>;
    fn transfer_bytes(&self) -> Result<u64, String>;
    fn has_bundled(&self) -> bool;
    fn bundled_bytes(&self) -> Result<u64, String>;
    fn archive_bytes(&self) -> Result<u64, String>;
    fn origin(&self, operation_id: &str) -> Result<DownloadOrigin, String>;
}
impl RecipeExt for Recipe {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > MAX_RECIPE {
            return Err("ダウンロード定義は64KiB以内で指定してください".into());
        }
        let recipe: Self =
            serde_json::from_slice(bytes).map_err(|_| "ダウンロード定義の形式が不正です")?;
        recipe.validate()?;
        Ok(recipe)
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        let bytes = serde_json::to_vec(self).map_err(|_| "ダウンロード定義を符号化できません")?;
        if bytes.len() > MAX_RECIPE {
            return Err("ダウンロード定義が64KiBを超えています".into());
        }
        Ok(bytes)
    }
    fn hash(&self) -> Result<String, String> {
        Ok(mon_core::hash::sha256_hex(self.bytes()?))
    }
    fn validate(&self) -> Result<u64, String> {
        self.validate_for(Target::current()?)
    }
    fn validate_for(&self, target: Target) -> Result<u64, String> {
        if self.schema_version != 4 {
            return Err("ダウンロード定義の形式版が未対応です".into());
        }
        self.manifest.validate(target)?;
        if self.sources.len() != self.manifest.files.len() {
            return Err("モデルファイルと配布元の構成が一致しません".into());
        }
        let mut total = 0_u64;
        let mut archives = std::collections::BTreeMap::new();
        for (file, source) in self.manifest.files.iter().zip(&self.sources) {
            if file.relative_path != source.relative_path
                || file.expected_size.is_none()
                || file.expected_hash.is_none()
            {
                return Err("全ダウンロードファイルに同順の配布元・容量・SHA-256が必要です".into());
            }
            if source.url == BUNDLED_WHISPER {
                if self.manifest.engine != Engine::Whisper
                    || self.manifest.target != Target::MacosAarch64
                    || self.manifest.engine_version != "v1.9.4"
                    || source.archive.is_none()
                    || !matches!(
                        (
                            file.role,
                            source.archive.as_ref().map(|a| a.member_path.as_str())
                        ),
                        (Role::Executable, Some("bin/whisper-cli"))
                            | (
                                Role::Notice,
                                Some("notices/whisper-MIT.txt" | "build-info.json")
                            )
                    )
                {
                    return Err("同梱実行ファイルの識別子・版・対象・構成が不正です".into());
                }
            } else if source.url == BUNDLED_ASR {
                if self.manifest.engine != Engine::Asr
                    || self.manifest.target != Target::MacosAarch64
                    || source.archive.is_none()
                    || !matches!(file.role, Role::Executable | Role::Notice)
                {
                    return Err("ASR同梱素材の対象・構成が不正です".into());
                }
            } else if source.url == BUNDLED_WINDOWS {
                if self.manifest.target != Target::WindowsX86_64
                    || source.archive.is_none()
                    || !matches!(
                        file.role,
                        Role::Executable | Role::RuntimeLibrary | Role::Notice
                    )
                {
                    return Err("Windows同梱素材の対象・構成が不正です".into());
                }
            } else {
                validate_url(&source.url)?;
            }
            if let Some(archive) = &source.archive {
                if archive.format != "tar"
                    || archive.expected_size == 0
                    || archive.expected_size > MAX_TOTAL
                    || !relative(&archive.member_path)
                    || !mon_core::hash::is_sha256_hex(&archive.expected_hash)
                {
                    return Err("アーカイブの形式・容量・SHA・対象パスが不正です".into());
                }
                let metadata = (archive.expected_size, &archive.expected_hash);
                if archives
                    .insert(&source.url, metadata)
                    .is_some_and(|previous| previous != metadata)
                {
                    return Err("同じアーカイブURLの容量・SHAが一致しません".into());
                }
            }
            total = total
                .checked_add(file.expected_size.unwrap())
                .filter(|n| *n <= MAX_TOTAL)
                .ok_or("ダウンロード合計容量の上限は32GiBです")?;
        }
        if self.sources.iter().any(|s| s.url == BUNDLED_WHISPER)
            && !self
                .manifest
                .files
                .iter()
                .zip(&self.sources)
                .any(|(f, s)| f.role == Role::Asr && s.url.starts_with("https://"))
        {
            return Err("同梱実行ファイルにはHTTPSの文字起こしモデルが必要です".into());
        }
        for (index, source) in self.sources.iter().enumerate() {
            if source.archive.is_none() && archives.contains_key(&source.url) {
                return Err("同じURLを通常ファイルとアーカイブには指定できません".into());
            }
            if source.archive.is_some()
                && self.sources[..index].iter().any(|previous| {
                    previous.url == source.url
                        && previous.archive.as_ref().map(|a| &a.member_path)
                            == source.archive.as_ref().map(|a| &a.member_path)
                })
            {
                return Err("同じアーカイブ内ファイルを重複指定できません".into());
            }
        }
        self.transfer_bytes()?;
        self.archive_bytes()?;
        self.bundled_bytes()?;
        self.bytes()?;
        Ok(total)
    }
    fn transfer_bytes(&self) -> Result<u64, String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut total = 0_u64;
        for (file, source) in self.manifest.files.iter().zip(&self.sources) {
            if is_bundled(&source.url)
                || crate::license::embedded_download_notice(file, source)?.is_some()
            {
                continue;
            }
            let size = match &source.archive {
                Some(archive) if seen.insert(&source.url) => archive.expected_size,
                Some(_) => 0,
                None => file.expected_size.ok_or("取得容量がありません")?,
            };
            total = total
                .checked_add(size)
                .filter(|n| *n <= MAX_TOTAL)
                .ok_or("通信容量の上限は32GiBです")?;
        }
        Ok(total)
    }
    fn has_bundled(&self) -> bool {
        self.sources.iter().any(|s| is_bundled(&s.url))
    }
    fn bundled_bytes(&self) -> Result<u64, String> {
        Ok(self
            .sources
            .iter()
            .find(|s| is_bundled(&s.url))
            .and_then(|s| s.archive.as_ref())
            .map_or(0, |a| a.expected_size))
    }
    fn archive_bytes(&self) -> Result<u64, String> {
        let mut seen = std::collections::BTreeSet::new();
        self.sources
            .iter()
            .filter_map(|source| source.archive.as_ref().filter(|_| seen.insert(&source.url)))
            .try_fold(0_u64, |n, a| {
                n.checked_add(a.expected_size)
                    .filter(|n| *n <= MAX_TOTAL)
                    .ok_or_else(|| "アーカイブ容量の上限は32GiBです".into())
            })
    }
    fn origin(&self, operation_id: &str) -> Result<DownloadOrigin, String> {
        Ok(DownloadOrigin {
            operation_id: operation_id.into(),
            recipe_hash: self.hash()?,
            sources: self.sources.clone(),
            recipe_schema_version: self.schema_version,
        })
    }
}

/// The already-stored manifest completes this recipe; no machine paths or
/// execution capabilities travel.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DownloadOrigin {
    operation_id: String,
    recipe_hash: String,
    sources: Vec<DownloadSource>,
    recipe_schema_version: u32,
}
impl DownloadOrigin {
    pub fn matches(&self, operation: &str, recipe: &str) -> bool {
        self.operation_id == operation && self.recipe_hash == recipe
    }
    pub fn identity(&self) -> (&str, &str) {
        (&self.operation_id, &self.recipe_hash)
    }
    pub fn validate(&self, manifest: &PackageManifest, manifest_hash: &str) -> Result<(), String> {
        if !uuid::Uuid::parse_str(&self.operation_id)
            .is_ok_and(|id| id.to_string() == self.operation_id)
        {
            return Err("ダウンロード由来の操作IDが不正です".into());
        }
        let recipe = Recipe {
            schema_version: self.recipe_schema_version,
            manifest: manifest.clone(),
            sources: self.sources.clone(),
        };
        // Portable evidence validation must not depend on this host's target.
        recipe.validate_for(manifest.target)?;
        let canonical = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
        if recipe.hash()? != self.recipe_hash
            || mon_core::hash::sha256_hex(canonical) != manifest_hash
        {
            return Err("ダウンロード由来の定義・manifest・SHAが一致しません".into());
        }
        Ok(())
    }
}

pub fn validate_url(value: &str) -> Result<(), String> {
    // Initial recipes reject credentials/tokens; HTTPS CDN redirects may carry
    // signed queries internally. This does not authenticate the publisher.
    let invalid = || "配布元は認証情報・query・fragmentを含まないHTTPS URLで指定してください";
    if value.len() > 4096
        || !value.starts_with("https://")
        || value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(invalid().into());
    }
    let authority = value["https://".len()..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(invalid().into());
    }
    let parsed = url::Url::parse(value).map_err(|_| invalid())?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_url;

    #[test]
    fn recipe_rejects_plaintext_credentials_tokens_fragments_and_normalized_unsafe_urls() {
        for url in [
            "http://example.com/file",
            "file:///etc/passwd",
            "https://user:secret@example.com/file",
            "https://@example.com/file",
            "https://example.com/file?token=secret",
            "https://example.com/file#x",
            " https://example.com/file",
            "https://example.com\\file",
            "https://example.com/\nfile",
            "https:///",
            "--config",
        ] {
            assert!(validate_url(url).is_err(), "accepted {url:?}");
        }
    }
}
