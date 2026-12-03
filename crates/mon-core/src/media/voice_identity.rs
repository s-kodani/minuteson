//! Persisted speaker vectors and matching metadata.
use serde::{Deserialize, Serialize};

pub const EXTRACTOR: &str = "sherpa-1.13.8-mono16k-normalized-v1";
pub const MAX_DIMENSION: usize = 4096;

pub fn normalize(values: &[f32]) -> Result<Vec<f32>, String> {
    if values.is_empty() || values.len() > MAX_DIMENSION || values.iter().any(|v| !v.is_finite()) {
        return Err("声の特徴量の次元・数値が不正です".into());
    }
    let norm = values
        .iter()
        .map(|v| f64::from(*v).powi(2))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm < 1e-12 {
        return Err("声の特徴量が空です".into());
    }
    Ok(values
        .iter()
        .map(|v| (f64::from(*v) / norm) as f32)
        .collect())
}
pub fn encode(values: &[f32]) -> Result<Vec<u8>, String> {
    Ok(normalize(values)?
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect())
}
pub fn decode(bytes: &[u8], dimension: usize) -> Result<Vec<f32>, String> {
    if dimension == 0 || dimension > MAX_DIMENSION || bytes.len() != dimension * 4 {
        return Err("保存された声の特徴量の長さが不正です".into());
    }
    let values: Vec<_> = bytes
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    let normalized = normalize(&values)?;
    if values
        .iter()
        .zip(&normalized)
        .any(|(a, b)| (a - b).abs() > 1e-5)
    {
        return Err("保存された声の特徴量が正規化されていません".into());
    }
    Ok(normalized)
}
pub fn centroid(values: &[Vec<f32>]) -> Result<Vec<f32>, String> {
    let Some(first) = values.first() else {
        return Err("登録した声がありません".into());
    };
    let mut sum = vec![0.0f64; first.len()];
    for value in values {
        if value.len() != sum.len() {
            return Err("声の特徴量の次元が一致しません".into());
        }
        for (s, v) in sum.iter_mut().zip(normalize(value)?) {
            *s += f64::from(v);
        }
    }
    normalize(
        &sum.into_iter()
            .map(|v| (v / values.len() as f64) as f32)
            .collect::<Vec<_>>(),
    )
}
pub fn similarity(a: &[f32], b: &[f32]) -> Result<f64, String> {
    if a.len() != b.len() {
        return Err("声の特徴量の次元が一致しません".into());
    }
    Ok(normalize(a)?
        .iter()
        .zip(normalize(b)?)
        .map(|(a, b)| f64::from(*a) * f64::from(b))
        .sum::<f64>()
        .clamp(-1.0, 1.0))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Window {
    pub speaker_id: String,
    pub track_id: String,
    pub start_us: i64,
    pub end_us: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchingPolicy {
    source: String,
    version: String,
    pub min_query_duration_us: i64,
}
impl MatchingPolicy {
    pub fn fixed() -> Self {
        Self {
            source: "user_settings".into(),
            version: "user_thresholds_v1".into(),
            min_query_duration_us: 3_000_000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vectors_reject_corruption_and_preserve_f32_bytes() {
        let bytes = encode(&[3., 4.]).unwrap();
        assert_eq!(decode(&bytes, 2).unwrap(), vec![0.6, 0.8]);
        assert!(decode(&bytes, 3).is_err());
        assert!(encode(&[f32::NAN]).is_err());
        assert!(encode(&[0., 0.]).is_err());
        assert!(decode(&[0; 8], 2).is_err());
        assert!(normalize(&vec![1.; 4097]).is_err());
    }
    #[test]
    fn centroid_and_cosine_do_not_treat_opposite_or_different_dimensions_as_identity() {
        assert!(centroid(&[vec![1., 0.], vec![-1., 0.]]).is_err());
        assert_eq!(
            centroid(&[vec![3., 0.], vec![2., 0.]]).unwrap(),
            vec![1., 0.]
        );
        assert_eq!(similarity(&[1., 0.], &[0., 1.]).unwrap(), 0.);
        assert!(similarity(&[1.], &[1., 0.]).is_err());
    }
}
