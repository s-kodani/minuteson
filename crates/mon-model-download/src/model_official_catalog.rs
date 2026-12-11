//! Version-fixed download choices. Availability here is not measured quality,
//! publisher signature authentication, execution consent, or profile selection.
use crate::model_download_recipe::Recipe;
use crate::model_download_recipe::{RecipeExt, RecipeReviewExt};
use mon_core::model::TokenLimits;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Choice {
    pub(crate) id: String,
    label: String,
    description: String,
    pub(crate) recipe: Recipe,
    #[serde(default)]
    token_limits: Option<TokenLimits>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionView {
    pub id: String,
    pub label: String,
    description: String,
    pub definition: String,
    pub review: crate::model_download_recipe::Review,
    token_limits: Option<TokenLimits>,
    license_summary: crate::model_license::LicenseSummary,
}
#[cfg(any(target_os = "macos", test))]
fn fixed_choices(source: &str) -> Result<Vec<Choice>, String> {
    serde_json::from_str(source).map_err(|_| "モデル選択情報を読み取れません".into())
}
fn option_view(choice: Choice) -> Result<OptionView, String> {
    if choice.recipe.manifest.engine == crate::model_inspection::Engine::Llama {
        choice
            .token_limits
            .as_ref()
            .ok_or("議事録モデルの入力・出力トークン上限がありません")?
            .validate()?;
    } else if choice.token_limits.is_some() {
        return Err("トークン上限は議事録モデルにだけ指定してください".into());
    }
    Ok(OptionView {
        license_summary: crate::model_license::official_summary(&choice.recipe.manifest)?,
        id: choice.id,
        label: choice.label,
        description: choice.description,
        definition: String::from_utf8(choice.recipe.bytes()?).map_err(|e| e.to_string())?,
        review: choice.recipe.review()?,
        token_limits: choice.token_limits,
    })
}

#[cfg(windows)]
pub fn options_windows(root: &std::path::Path) -> Result<Vec<OptionView>, String> {
    let choices: Vec<Choice> = serde_json::from_slice(&crate::windows_runtime::catalog(root)?)
        .map_err(|e| e.to_string())?;
    choices.into_iter().map(option_view).collect()
}

#[cfg(target_os = "macos")]
pub fn options_macos() -> Result<Vec<OptionView>, String> {
    let mut result = Vec::new();
    for (name, recipe) in crate::model_whisper_catalog::recipes()? {
        result.push(OptionView {
            license_summary: crate::model_license::official_summary(&recipe.manifest)?,
            id: format!("whisper-194-{name}-multilingual-vad620"),
            label: format!("Whisper {name}（多言語）"),
            description: format!("Whisper {name}（多言語）と発話区間検知用のSilero VADを準備します。文字起こしでは利用可能なGPUを使います。"),
            definition: String::from_utf8(recipe.bytes()?).map_err(|e| e.to_string())?,
            review: recipe.review()?,
            token_limits: None,
        });
    }
    for source in [
        include_str!("../../../app/model-catalog/macos.json"),
        include_str!("../../../app/model-catalog/asr-transducer.json"),
    ] {
        for choice in fixed_choices(source)? {
            result.push(option_view(choice)?);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_inspection::{Engine, Role, Target};

    // 定義はビルドする OS によらず macOS 向けなので、Windows でも確かめる。
    #[test]
    fn fixed_catalog_is_bounded_complete_and_places_no_check_only_programs() {
        let choices = [
            include_str!("../../../app/model-catalog/macos.json"),
            include_str!("../../../app/model-catalog/asr-transducer.json"),
        ]
        .into_iter()
        .flat_map(|source| fixed_choices(source).unwrap())
        .collect::<Vec<_>>();
        assert_eq!(choices.len(), 11);
        let mut ids = std::collections::BTreeSet::new();
        for choice in choices {
            assert!(ids.insert(choice.id.clone()));
            let recipe = choice.recipe;
            recipe.validate_for(Target::MacosAarch64).unwrap();
            assert!(!recipe.has_bundled());
            if let Some(limits) = &choice.token_limits {
                let file = recipe
                    .manifest
                    .files
                    .iter()
                    .find(|f| f.role == Role::Llm)
                    .unwrap();
                let proof = mon_processing::local_engine::Fingerprint {
                    path: "/not-executed/model.gguf".into(),
                    size: file.expected_size.unwrap(),
                    sha256: file.expected_hash.clone().unwrap(),
                };
                mon_processing::generation::check_reviewed_limits(&proof).unwrap();
                assert_eq!(
                    (
                        limits.max_input_tokens,
                        limits.max_output_tokens,
                        limits.max_context_tokens
                    ),
                    if choice.id.contains("qwen35-") {
                        (262144, 32768, 262144)
                    } else if choice.id.contains("gemma4-") {
                        (131072, 32768, 131072)
                    } else if matches!(
                        choice.id.as_str(),
                        "llama-b11533-qwen3-8b-q4km" | "llama-b11533-qwen3-4b-q4km"
                    ) {
                        (40960, 32768, 40960)
                    } else {
                        panic!("unverified minutes model")
                    }
                );
            }
            // 実行ファイルを置くのは、そのファイルを常駐ワーカーが読み込む
            // Nemotron のライブラリだけ。
            let programs: Vec<_> = recipe
                .manifest
                .files
                .iter()
                .filter(|file| file.role == Role::Executable)
                .map(|file| file.relative_path.as_str())
                .collect();
            if recipe.manifest.backend.is_some() && recipe.manifest.engine == Engine::Sherpa {
                assert_eq!(programs.len(), 1, "{}", choice.id);
                assert!(programs[0].ends_with(".dylib"), "{programs:?}");
            } else {
                assert!(programs.is_empty(), "{}: {programs:?}", choice.id);
            }
            let notices = match (recipe.manifest.engine, &recipe.manifest.backend) {
                (Engine::Llama, None) => 2,
                (Engine::Sherpa, None) => 5,
                // モデルの条件6件と、NeMo-Speech.cppの配布物に含まれる13件。
                (Engine::Sherpa, Some(_)) => 19,
                (Engine::Asr, _) => continue,
                _ => panic!("unverified catalog engine"),
            };
            assert_eq!(
                recipe
                    .manifest
                    .files
                    .iter()
                    .filter(|file| file.role == Role::Notice)
                    .count(),
                notices,
                "{}",
                choice.id
            );
            assert!(recipe.transfer_bytes().unwrap() < 6 * 1024 * 1024 * 1024);
            assert!(recipe
                .manifest
                .license_ref
                .ends_with("ライセンス本文はモデルと一緒に保存されます。"));
        }
    }
}
