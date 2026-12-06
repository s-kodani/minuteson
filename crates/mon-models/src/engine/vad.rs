//! Integer-only persisted VAD settings. Absent settings retain legacy CLI defaults.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct VadOptions {
    pub enabled: bool,
    pub threshold_milli: u32,
    pub min_speech_duration_ms: u32,
    pub min_silence_duration_ms: u32,
    pub max_speech_duration_s: u32,
    pub speech_pad_ms: u32,
    pub samples_overlap_ms: u32,
}
impl Default for VadOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_milli: 600,
            min_speech_duration_ms: 300,
            min_silence_duration_ms: 100,
            max_speech_duration_s: 30,
            speech_pad_ms: 30,
            samples_overlap_ms: 100,
        }
    }
}
impl VadOptions {
    pub fn validate(&self) -> Result<(), String> {
        if !(10..=990).contains(&self.threshold_milli)
            || !self.threshold_milli.is_multiple_of(10)
            || !(1..=5000).contains(&self.min_speech_duration_ms)
            || !(1..=5000).contains(&self.min_silence_duration_ms)
            || !(1..=120).contains(&self.max_speech_duration_s)
            || self.speech_pad_ms > 1000
            || self.samples_overlap_ms > 1000
            || !self.samples_overlap_ms.is_multiple_of(10)
            || self.min_speech_duration_ms > self.max_speech_duration_s * 1000
        {
            return Err("VADの数値が入力範囲外か、最小発話時間が最大発話区間を超えています".into());
        }
        Ok(())
    }
    pub fn args(&self, command: &mut std::process::Command) {
        command.args([
            "--vad-threshold",
            &format!("{:.2}", self.threshold_milli as f64 / 1000.0),
            "--vad-min-speech-duration-ms",
            &self.min_speech_duration_ms.to_string(),
            "--vad-min-silence-duration-ms",
            &self.min_silence_duration_ms.to_string(),
            "--vad-max-speech-duration-s",
            &self.max_speech_duration_s.to_string(),
            "--vad-speech-pad-ms",
            &self.speech_pad_ms.to_string(),
            "--vad-samples-overlap",
            &format!("{:.2}", self.samples_overlap_ms as f64 / 1000.0),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vad_settings_reject_invalid_combinations_and_preserve_disabled_values() {
        let v = VadOptions {
            enabled: false,
            threshold_milli: 990,
            ..Default::default()
        };
        v.validate().unwrap();
        for field in 0..8 {
            let mut bad = v;
            match field {
                0 => bad.threshold_milli = 601,
                1 => bad.threshold_milli = 1000,
                2 => bad.min_speech_duration_ms = 0,
                3 => bad.min_silence_duration_ms = 5001,
                4 => bad.max_speech_duration_s = 0,
                5 => bad.speech_pad_ms = 1001,
                6 => bad.samples_overlap_ms = 101,
                _ => {
                    bad.max_speech_duration_s = 1;
                    bad.min_speech_duration_ms = 1001;
                }
            }
            assert!(bad.validate().is_err());
        }
    }
}
