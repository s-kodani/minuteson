//! macOS の Whisper の取得定義を、固定の候補と配布情報から組み立てる。
//! 推論はアプリに入っている常駐ワーカーが行うので、モデルのパッケージには
//! 重み・VAD・利用条件の文書だけを置き、実行ファイルは置かない。
//! Windows の定義は、同梱の catalog.json をビルド時に組み立てる。
use crate::model_download_recipe::{DownloadSource, Recipe, RecipeExt};
use crate::model_inspection::{Engine, PackageFile, PackageManifest, Target};
use serde::Deserialize;

const REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";
const LICENSE_REF: &str = "whisper.cpp・OpenAI Whisper・Silero VAD（MIT） ; ライセンス本文と公式のモデルカードはモデルと一緒に保存されます。";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    files: Vec<PackageFile>,
    sources: Vec<DownloadSource>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Variant {
    name: String,
    bytes: u64,
    sha256: String,
}

fn variants() -> Result<Vec<Variant>, String> {
    let variants: Vec<Variant> = serde_json::from_str(include_str!(
        "../../../app/model-catalog/whisper-variants.json"
    ))
    .map_err(|_| "文字起こしモデルの候補情報が不正です")?;
    let names: Vec<_> = variants.iter().map(|v| v.name.as_str()).collect();
    if names != ["medium", "large-v3", "large-v3-turbo"]
        || variants.iter().any(|v| {
            v.bytes == 0
                || v.bytes > 4 * 1024 * 1024 * 1024
                || !mon_core::hash::is_sha256_hex(&v.sha256)
        })
    {
        return Err("文字起こしモデルの固定候補・容量・SHAが不正です".into());
    }
    Ok(variants)
}

fn recipe_for(variant: Variant) -> Result<Recipe, String> {
    let mut network: Network = serde_json::from_str(include_str!(
        "../../../app/model-catalog/whisper-network.json"
    ))
    .map_err(|_| "文字起こしモデルの固定配布情報が不正です")?;
    let vad: Network = serde_json::from_str(include_str!(
        "../../../app/model-catalog/whisper-vad-network.json"
    ))
    .map_err(|_| "VADの固定配布情報が不正です")?;
    let name = variant.name;
    let path = format!("models/ggml-{name}.bin");
    network.files[0].relative_path = path.clone();
    network.files[0].expected_size = Some(variant.bytes);
    network.files[0].expected_hash = Some(variant.sha256);
    network.sources[0].relative_path = path;
    network.sources[0].url =
        format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/{REVISION}/ggml-{name}.bin");
    network.files.extend(vad.files);
    network.sources.extend(vad.sources);
    let recipe = Recipe {
        schema_version: 4,
        manifest: PackageManifest {
            backend: None,
            schema_version: 1,
            engine: Engine::Whisper,
            engine_version: "v1.9.4".into(),
            model_name: format!("Whisper {name}（多言語）"),
            model_version: REVISION.into(),
            quantization: None,
            target: Target::MacosAarch64,
            license_ref: LICENSE_REF.into(),
            files: network.files,
        },
        sources: network.sources,
    };
    recipe.validate_for(Target::MacosAarch64)?;
    Ok(recipe)
}

/// 候補の名前と取得定義。画面に出す順に返す。
pub fn recipes() -> Result<Vec<(String, Recipe)>, String> {
    variants()?
        .into_iter()
        .map(|variant| Ok((variant.name.clone(), recipe_for(variant)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_inspection::Role;

    #[test]
    fn variants_place_only_weights_and_documents_without_a_runtime() {
        let recipes = recipes().unwrap();
        assert_eq!(
            recipes
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["medium", "large-v3", "large-v3-turbo"]
        );
        for (name, recipe) in &recipes {
            assert!(!recipe.has_bundled());
            assert_eq!(recipe.manifest.license_ref, LICENSE_REF);
            assert_eq!(
                recipe.manifest.files[0].relative_path,
                format!("models/ggml-{name}.bin")
            );
            let mut weights = 0;
            for (file, source) in recipe.manifest.files.iter().zip(&recipe.sources) {
                assert!(source.archive.is_none());
                match file.role {
                    Role::Asr | Role::Vad => weights += 1,
                    // 文書はアプリに入っている原文から配置し、通信しない。
                    Role::Notice => assert!(
                        crate::model_license::embedded_download_notice(file, source)
                            .unwrap()
                            .is_some(),
                        "{}",
                        file.relative_path
                    ),
                    other => panic!("unexpected role {other:?}"),
                }
            }
            assert_eq!(weights, 2);
            assert!(crate::model_license::official_summary(&recipe.manifest).is_ok());
        }
    }
}
