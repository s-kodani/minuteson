//! Frozen minutes-generation model and limits.
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LlamaConfig {
    // llama-completion, not the newer interactive/server-backed llama-cli.
    pub executable: Fingerprint,
    pub model: Fingerprint,
    pub threads: u32,
    pub context_tokens: u32,
    pub prediction_tokens: u32,
    pub gpu_layers: u32,
    pub seed: u32,
}
impl LlamaConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=64).contains(&self.threads)
            || !(2048..=262144).contains(&self.context_tokens)
            || !(64..=32768).contains(&self.prediction_tokens)
            || self.prediction_tokens > self.context_tokens - 256
            || self.gpu_layers > 256
        {
            return Err("議事録エンジンのスレッド数・コンテキスト・出力上限が不正です".into());
        }
        Ok(())
    }
    pub fn verify(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        self.validate()?;
        self.executable.verify(cancelled)?;
        self.model.verify(cancelled)
    }
}
