use super::request::valid_uid;
use serde_json::Value;
use std::collections::BTreeSet;

/// Return indices into native metadata, preserving OS-only fields such as
/// AudioObjectID. Stable Unicode ordering is independent of the host locale.
pub fn order(bytes: &[u8]) -> Result<Vec<u32>, &'static str> {
    if bytes.len() > 512 * 1024 {
        return Err("capture catalog metadata exceeds capacity");
    }
    let rows: Vec<Value> = serde_json::from_slice(bytes).map_err(|_| "invalid capture catalog")?;
    if rows.len() > 128 {
        return Err("capture catalog exceeds capacity");
    }
    let mut seen = BTreeSet::new();
    let mut indices = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let name = row["name"]
            .as_str()
            .filter(|n| valid_uid(n))
            .ok_or("invalid capture name")?;
        let uid = row["uid"]
            .as_str()
            .filter(|n| valid_uid(n))
            .ok_or("invalid microphone UID")?;
        if !seen.insert(uid) {
            return Err("ambiguous capture identities");
        }
        indices.push((name.to_lowercase(), uid.to_owned(), index as u32));
    }
    indices.sort();
    Ok(indices.into_iter().map(|(_, _, index)| index).collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_is_bounded_and_sorted() {
        let devices = serde_json::json!([{"uid":"b","name":"ZOOM"},{"uid":"a","name":"alpha"}]);
        assert_eq!(
            order(&serde_json::to_vec(&devices).unwrap()).unwrap(),
            vec![1, 0]
        );
        let overflow = vec![serde_json::json!({"uid":"x","name":"x"}); 129];
        assert!(order(&serde_json::to_vec(&overflow).unwrap()).is_err());
        let duplicate = vec![serde_json::json!({"uid":"x","name":"x"}); 2];
        assert!(order(&serde_json::to_vec(&duplicate).unwrap()).is_err());
    }
}
