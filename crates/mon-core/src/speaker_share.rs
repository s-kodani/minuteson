//! 発言の中で各話者が話した時間と、メインの話者の決め方。
//!
//! 話者分離の結果、1つの発言に複数の話者が付くことがある。実際はほとんど1人が話している
//! ことが多いので、話した時間でメインの話者を決め、ごく短い話者は付けない。
//! 新しく話者を割り当てる経路（話者分離・本文の再生成・話者割り当ての更新）は、
//! すべてこの規則を使う。

use std::collections::BTreeMap;

/// 発言の中でこれより短い話者は、発言の話者に付けない（マイクロ秒）。
/// ただし、いちばん長く話した話者は必ず残す。
pub const MIN_SPEAKER_US: i64 = 500_000;

/// 発言の範囲 `[start_us, end_us)` で、話者ごとに話した時間（マイクロ秒）を求める。
/// 同じ話者の区間が重なっていても、重なった時間は1回だけ数える。
/// 範囲と重ならない話者は結果に入れない。
pub fn speaking_us<K: Ord>(
    segments: impl IntoIterator<Item = (K, i64, i64)>,
    start_us: i64,
    end_us: i64,
) -> BTreeMap<K, i64> {
    let mut clipped: BTreeMap<K, Vec<(i64, i64)>> = BTreeMap::new();
    for (speaker, start, end) in segments {
        let (start, end) = (start.max(start_us), end.min(end_us));
        if start < end {
            clipped.entry(speaker).or_default().push((start, end));
        }
    }
    clipped
        .into_iter()
        .map(|(speaker, mut spans)| {
            spans.sort_unstable();
            let (mut total, mut current) = (0, spans[0]);
            for &(start, end) in &spans[1..] {
                if start <= current.1 {
                    current.1 = current.1.max(end);
                } else {
                    total += current.1 - current.0;
                    current = (start, end);
                }
            }
            (speaker, total + current.1 - current.0)
        })
        .collect()
}

/// 話した時間の長い順に並べる。同じ長さは、渡された順（これまでの順）のままにする。
pub fn rank_by_speaking<K>(mut shares: Vec<(K, i64)>) -> Vec<(K, i64)> {
    shares.sort_by_key(|share| std::cmp::Reverse(share.1));
    shares
}

/// 話した時間の長い順に並べ、`MIN_SPEAKER_US` 未満の話者を外す。
/// いちばん長く話した話者は、全員が短くても残す。先頭がメインの話者になる。
pub fn assign_by_speaking<K>(shares: Vec<(K, i64)>) -> Vec<K> {
    rank_by_speaking(shares)
        .into_iter()
        .enumerate()
        .filter(|(index, (_, duration))| *index == 0 || *duration >= MIN_SPEAKER_US)
        .map(|(_, (speaker, _))| speaker)
        .collect()
}

/// 発言の話者（これまでの順）の中で、メインの話者の位置を返す。
/// 話した時間がいちばん長い話者で、同じ長さならこれまでの順で先の話者。
/// 話した時間を求められない（どの話者も0）ときは、先頭を返す。話者がいなければ `None`。
pub fn main_index<K: Ord>(speakers: &[K], durations: &BTreeMap<K, i64>) -> Option<usize> {
    let mut best: Option<(usize, i64)> = None;
    for (index, speaker) in speakers.iter().enumerate() {
        let duration = durations.get(speaker).copied().unwrap_or(0);
        if best.is_none_or(|(_, longest)| duration > longest) {
            best = Some((index, duration));
        }
    }
    best.map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_speaker_overlaps_are_counted_once_and_clipped_to_the_range() {
        let shares = speaking_us(
            [
                ("a", 0, 400),
                ("a", 300, 700),
                ("b", 650, 2_000),
                ("c", 2_000, 3_000),
            ],
            100,
            1_000,
        );
        assert_eq!(shares.get("a"), Some(&600));
        assert_eq!(shares.get("b"), Some(&350));
        assert_eq!(shares.get("c"), None);
    }

    #[test]
    fn longest_speaker_comes_first_and_ties_keep_the_given_order() {
        let ranked = rank_by_speaking(vec![("a", 100), ("b", 300), ("c", 300), ("d", 50)]);
        assert_eq!(
            ranked.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["b", "c", "a", "d"]
        );
    }

    #[test]
    fn speakers_under_half_a_second_are_dropped_but_the_longest_is_kept() {
        assert_eq!(
            assign_by_speaking(vec![("a", 499_999), ("b", 2_000_000), ("c", 500_000)]),
            ["b", "c"]
        );
        assert_eq!(
            assign_by_speaking(vec![("a", 100_000), ("b", 300_000)]),
            ["b"]
        );
        assert_eq!(
            assign_by_speaking(vec![("a", 100_000), ("b", 100_000)]),
            ["a"]
        );
        assert!(assign_by_speaking(Vec::<(&str, i64)>::new()).is_empty());
    }

    #[test]
    fn main_speaker_is_the_longest_and_falls_back_to_the_first() {
        let durations = BTreeMap::from([("a", 10), ("b", 30), ("c", 30)]);
        assert_eq!(main_index(&["a", "b", "c"], &durations), Some(1));
        assert_eq!(main_index(&["c", "b"], &durations), Some(0));
        assert_eq!(main_index(&["x", "y"], &durations), Some(0));
        assert_eq!(main_index::<&str>(&[], &durations), None);
    }
}
