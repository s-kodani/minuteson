//! A single Markdown document framed by JSON. New jobs resolve citations before saving.
use super::llama::{self, LlamaConfig};
use crate::storage::minutes_markdown::validate_text;
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

pub(super) mod citations;
pub(super) mod format;

// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
pub(crate) use mon_core::job::minutes::{
    schema, system, PromptVersion, CITATION_MARKER_RULE, CONCISE_SYSTEM,
};

pub(crate) fn text(value: Value) -> Result<String, String> {
    let mut object = value
        .as_object()
        .cloned()
        .ok_or("議事録の本文出力が不正です")?;
    if object.len() != 1 {
        return Err("議事録出力はMarkdown本文のみを指定してください".into());
    }
    let markdown = object
        .remove("markdown")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or("議事録のMarkdown本文がありません")?;
    validate_text(&markdown)?;
    if markdown.trim().is_empty() {
        return Err("議事録の生成結果が空です".into());
    }
    Ok(markdown)
}

// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(dead_code)]
pub(crate) fn run(
    config: &LlamaConfig,
    directory: &Path,
    prompt: &str,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<String>, String> {
    let schema = schema();
    llama::run_unit(
        config,
        directory,
        CONCISE_SYSTEM,
        prompt,
        &schema,
        timeout,
        cancelled,
    )?
    .map(text)
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_prompt_revisions_are_rejected() {
        for old in [
            "legacy",
            "inlineEvidenceV1",
            "inlineEvidenceV2",
            "compactEvidenceV3",
            "conciseSummaryV4",
        ] {
            assert!(serde_json::from_value::<PromptVersion>(json!(old)).is_err());
        }
        assert_eq!(PromptVersion::CustomPromptsV5.schema(), schema());
    }
    #[test]
    fn exact_markdown_is_not_trimmed_rebuilt_or_given_item_evidence_metadata() {
        let markdown=" \n# 会議\n\n- **人間が編集する本文**\n\n[区間](audio:00:00:00.000001-00:00:00.999999)\n";
        assert_eq!(text(json!({"markdown":markdown})).unwrap(), markdown);
        for value in [
            json!({}),
            json!({"markdown":null}),
            json!({"markdown":" \n"}),
            json!({"markdown":"a\0b"}),
            json!({"markdown":"本文","items":[]}),
            json!({"markdown":"本文","evidence":[]}),
            json!({"markdown":["本文"]}),
        ] {
            assert!(text(value).is_err());
        }
    }
    #[test]
    fn local_adapter_returns_only_the_exact_markdown_without_rich_item_schema() {
        use crate::local_engine::Fingerprint;
        use mon_test_worker::Step;
        let root = tempfile::tempdir().unwrap();
        let executable = crate::test_support::fake_worker(
            root.path(),
            "llama-completion",
            "--file",
            &[
                Step::RecordArgs {
                    path: "{unit_dir}/args.log".into(),
                },
                Step::Stdout {
                    text: concat!(
                        r#"{"markdown":" \n# 会議\n- 点検日\n"}"#,
                        "\n[end of text]\n"
                    )
                    .into(),
                },
            ],
        );
        let model = root.path().join("model.gguf");
        std::fs::write(&model, b"synthetic GGUF").unwrap();
        let config = LlamaConfig {
            executable: Some(
                Fingerprint::capture(&executable, &crate::test_support::never_cancelled).unwrap(),
            ),
            model: Fingerprint::capture(&model, &crate::test_support::never_cancelled).unwrap(),
            threads: 2,
            context_tokens: 2048,
            prediction_tokens: 256,
            gpu_layers: 0,
            seed: 1,
        };
        let directory = root.path().join("unit");
        std::fs::create_dir(&directory).unwrap();
        assert_eq!(
            run(
                &config,
                &directory,
                "引用された会議内容",
                Duration::from_secs(5),
                &crate::test_support::never_cancelled
            )
            .unwrap(),
            Some(" \n# 会議\n- 点検日\n".into())
        );
        let schema: Value =
            serde_json::from_slice(&std::fs::read(directory.join("schema.json")).unwrap()).unwrap();
        assert_eq!(
            schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            vec!["markdown"]
        );
        let args = std::fs::read_to_string(directory.join("args.log")).unwrap();
        assert!(args.contains("--offline"));
        assert!(!directory.join("items.json").exists());
    }
}

#[cfg(test)]
mod concise_tests {
    use super::*;
    #[test]
    fn summary_budget_is_versioned_and_only_applies_to_summary_prose() {
        let v = PromptVersion::CustomPromptsV5;
        assert!(v.is_compact());
        for system in [v.extract_system(), v.merge_system()] {
            assert!(system.contains("500文字以内"));
            assert!(system.contains("決定事項とToDoは要約とは別"));
            assert!(system.contains("根拠の再生リンクは文字数に含めません"));
        }
        assert_eq!(v.schema(), schema());
        assert_eq!(serde_json::to_value(v).unwrap(), "customPromptsV5");
    }
}
