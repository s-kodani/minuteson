//! Model policy shared by the catalog and generation.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tokenizer {
    Utf8ByteBpe,
    Gguf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TokenLimits {
    pub max_input_tokens: u32,
    pub max_output_tokens: u32,
    pub max_context_tokens: u32,
    pub tokenizer: Tokenizer,
}

impl TokenLimits {
    pub fn validate(&self) -> Result<(), String> {
        if !(2048..=1_048_576).contains(&self.max_context_tokens)
            || !(2048..=self.max_context_tokens).contains(&self.max_input_tokens)
            || !(64..=self.max_context_tokens).contains(&self.max_output_tokens)
        {
            return Err("モデル選択情報の入力・出力トークン上限が不正です".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_limits_keep_the_existing_json_fields_and_validation() {
        let value = json!({
            "maxInputTokens": 2048,
            "maxOutputTokens": 64,
            "maxContextTokens": 4096,
            "tokenizer": "utf8_byte_bpe"
        });
        let limits: TokenLimits = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(limits.tokenizer, Tokenizer::Utf8ByteBpe);
        limits.validate().unwrap();
        assert_eq!(serde_json::to_value(limits).unwrap(), value);

        let mut value = value;
        value["maxOutputTokens"] = json!(63);
        let limits: TokenLimits = serde_json::from_value(value.clone()).unwrap();
        assert!(limits.validate().is_err());
        value["unexpected"] = json!(1);
        assert!(serde_json::from_value::<TokenLimits>(value).is_err());
    }
}
