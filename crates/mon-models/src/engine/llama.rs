//! Frozen minutes-generation model and limits.
use mon_native::file_verification::Fingerprint;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LlamaConfig {
    /// The program of a package placed before #382. Inference runs in the
    /// resident worker, so newer packages have none. Omitted when absent so
    /// that saved jobs and their hashes stay identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<Fingerprint>,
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
        if let Some(executable) = &self.executable {
            executable.verify(cancelled)?;
        }
        self.model.verify(cancelled)
    }
}
