//! Fixed speaker-feature extraction inputs.
use super::sherpa::SherpaConfig;
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExtractorConfig {
    pub library_index: usize,
    pub helper: Fingerprint,
    pub library: Fingerprint,
}

impl ExtractorConfig {
    pub fn capture(helper: &Path, engine: &SherpaConfig) -> Result<Self, String> {
        let matches: Vec<_> = engine
            .runtime_libraries
            .iter()
            .filter(|proof| {
                proof.path.file_name().is_some_and(|name| {
                    name == if cfg!(windows) {
                        "sherpa-onnx-c-api.dll"
                    } else {
                        "libsherpa-onnx-c-api.dylib"
                    }
                })
            })
            .collect();
        if matches.is_empty() {
            return Err("この話者分離モデルは声の登録に必要な部品を含まない旧構成です。「設定」の「ローカルAI」で話者分離モデルの「ダウンロードして使用」を実行してから、声を登録してください".into());
        }
        if matches.len() != 1 {
            return Err("固定した話者エンジンに一意のC APIランタイムが必要です".into());
        }
        let config = Self {
            library_index: engine
                .runtime_libraries
                .iter()
                .position(|p| std::ptr::eq(p, matches[0]))
                .ok_or("抽出ランタイムの位置がありません")?,
            helper: Fingerprint::capture(helper, &|| false)?,
            library: matches[0].clone(),
        };
        config.validate(engine)?;
        Ok(config)
    }

    pub fn validate(&self, engine: &SherpaConfig) -> Result<(), String> {
        if !cfg!(any(target_os = "macos", windows)) {
            return Err("保存区間の特徴量抽出は現在macOSだけに対応しています".into());
        }
        engine.validate_settings(None)?;
        if engine.runtime_libraries.get(self.library_index) != Some(&self.library)
            || engine
                .runtime_libraries
                .iter()
                .filter(|p| *p == &self.library)
                .count()
                != 1
        {
            return Err("特徴量抽出のランタイムが固定エンジンと一致しません".into());
        }
        for proof in [&self.helper, &self.library] {
            if !proof.path.is_absolute()
                || proof
                    .path
                    .to_str()
                    .is_none_or(|text| text.len() > 4096 || text.contains(['\0', '\n', '\r']))
                || proof.size == 0
                || proof.sha256.len() != 64
                || !proof
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err("特徴量抽出の固定指紋が不正です".into());
            }
        }
        Ok(())
    }
}
