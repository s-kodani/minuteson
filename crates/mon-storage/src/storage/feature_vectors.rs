//! Bounded feature vectors scoped to one open store.
use super::Storage;
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
pub(super) struct Cache {
    values: HashMap<String, Vec<f32>>,
    order: VecDeque<String>,
    bytes: usize,
}
impl Cache {
    fn get(&self, key: &str) -> Option<Vec<f32>> {
        self.values.get(key).cloned()
    }
    fn put(&mut self, key: String, vector: Vec<f32>) {
        if self.values.contains_key(&key)
            || mon_core::media::voice_identity::normalize(&vector).is_err()
        {
            return;
        }
        while self.values.len() >= 2048 || self.bytes + vector.len() * 4 > 16 * 1024 * 1024 {
            let Some(old) = self.order.pop_front() else {
                return;
            };
            if let Some(v) = self.values.remove(&old) {
                self.bytes -= v.len() * 4;
            }
        }
        self.bytes += vector.len() * 4;
        self.order.push_back(key.clone());
        self.values.insert(key, vector);
    }
}
impl Storage {
    pub(crate) fn cached_feature(&self, key: &str) -> Option<Vec<f32>> {
        self.feature_vectors.lock().ok().and_then(|c| c.get(key))
    }
    pub(crate) fn cache_feature(&self, key: String, vector: Vec<f32>) {
        if let Ok(mut c) = self.feature_vectors.lock() {
            c.put(key, vector);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feature_cache_is_bounded_and_keeps_exact_valid_vectors() {
        let mut cache = Cache::default();
        for i in 0..2050 {
            cache.put(i.to_string(), vec![0.25, -0.75]);
        }
        assert_eq!(cache.values.len(), 2048);
        assert_eq!(cache.bytes, 2048 * 8);
        assert!(cache.get("0").is_none());
        assert_eq!(cache.get("2049"), Some(vec![0.25, -0.75]));
        for v in [vec![], vec![0.0], vec![f32::NAN], vec![f32::INFINITY]] {
            cache.put("invalid".into(), v);
        }
        assert!(cache.get("invalid").is_none());
        cache.put("oversize".into(), vec![1.0; 16 * 1024 * 1024 / 4 + 1]);
        assert!(cache.get("oversize").is_none());
        assert!(cache.bytes <= 16 * 1024 * 1024);
    }
}
