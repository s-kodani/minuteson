//! Versioned quality gate. Normalization is for comparison only; accepted
//! engine text and timestamps are never edited by this module.
use super::whisper::{self, AsrConfig, Segment};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Reason {
    Repetition,
}

pub(super) fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn repeated_at(items: &[(String, i64, i64)], first: usize) -> Option<usize> {
    for width in 1..=3 {
        if first + width * 3 > items.len() {
            continue;
        }
        // Do not turn nine short acknowledgements into a qualifying
        // three-segment phrase merely by grouping them in threes.
        if (1..width).any(|p| {
            width % p == 0 && (0..width).all(|i| items[first + i].0 == items[first + i % p].0)
        }) {
            continue;
        }
        let chars: usize = items[first..first + width]
            .iter()
            .map(|v| v.0.chars().count())
            .sum();
        if chars < 6 {
            continue;
        }
        let mut end = first + width;
        while end < items.len() && items[end].0 == items[first + (end - first) % width].0 {
            end += 1;
            let cycles = (end - first) / width;
            if cycles >= 3
                && (chars * cycles >= 48 || items[end - 1].2 - items[first].1 >= 12_000_000)
            {
                return Some(end);
            }
        }
    }
    None
}

fn repeated(items: &[(String, i64, i64)]) -> bool {
    (0..items.len()).any(|first| repeated_at(items, first).is_some())
}

// Catch a whole segment that repeats without punctuation as well.
fn periodic(text: &str, duration: i64) -> bool {
    let chars: Vec<_> = text.chars().collect();
    if chars.len() < 18 {
        return false;
    }
    let mut prefix = vec![0; chars.len()];
    for i in 1..chars.len() {
        let mut j = prefix[i - 1];
        while j > 0 && chars[i] != chars[j] {
            j = prefix[j - 1];
        }
        if chars[i] == chars[j] {
            j += 1;
        }
        prefix[i] = j;
    }
    let period = chars.len() - prefix[chars.len() - 1];
    period >= 6
        && chars.len() % period == 0
        && chars.len() / period >= 3
        && (chars.len() >= 48 || duration >= 12_000_000)
}

pub(super) fn reasons(segments: &[Segment]) -> Vec<Reason> {
    let whole: Vec<_> = segments
        .iter()
        .map(|s| (normalized(&s.text), s.start_us, s.end_us))
        .filter(|v| !v.0.is_empty())
        .collect();
    let sentences: Vec<_> = segments
        .iter()
        .flat_map(|s| {
            s.text
                .split(['。', '！', '？', '.', '!', '?', '\n'])
                .map(move |part| (normalized(part), s.start_us, s.end_us))
        })
        .filter(|v| !v.0.is_empty())
        .collect();
    let mut result = vec![];
    if repeated(&whole) || repeated(&sentences) || whole.iter().any(|v| periodic(&v.0, v.2 - v.1)) {
        result.push(Reason::Repetition);
    }
    result
}

pub(super) fn whole_input_review(segments: &[Segment], track: &str) -> Vec<super::ReviewRange> {
    let whole: Vec<_> = segments
        .iter()
        .map(|s| (normalized(&s.text), s.start_us, s.end_us))
        .filter(|item| !item.0.is_empty())
        .collect();
    let mut spans: Vec<_> = whole
        .iter()
        .filter(|item| periodic(&item.0, item.2 - item.1))
        .map(|item| (item.1, item.2))
        .collect();
    let mut first = 0;
    while first < whole.len() {
        if let Some(end) = repeated_at(&whole, first) {
            let last = whole[first..end].iter().map(|item| item.2).max().unwrap();
            spans.push((whole[first].1, last));
            first = end;
        } else {
            first += 1;
        }
    }
    spans.sort_unstable();
    let mut ranges: Vec<super::ReviewRange> = Vec::new();
    for (start_us, end_us) in spans {
        if let Some(last) = ranges.last_mut().filter(|last| start_us <= last.end_us) {
            last.end_us = last.end_us.max(end_us);
        } else {
            ranges.push(super::ReviewRange {
                track_id: track.to_owned(),
                start_us,
                end_us,
                reason: "repetition_in_whole_input".into(),
            });
        }
    }
    ranges
}

pub(super) fn run(
    config: &AsrConfig,
    directory: &Path,
    duration: i64,
    suppress: bool,
    guarded: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<PathBuf>, mon_contracts::ProcessingError> {
    let Some(first) = whisper::run_unit_with_suppression(
        config,
        directory,
        duration,
        Duration::from_secs(1800),
        suppress,
        cancelled,
    )?
    else {
        return Ok(None);
    };

    if guarded && !reasons(&first).is_empty() {
        return Err(mon_contracts::ProcessingError::quality(
            "文字起こしに反復を検出しました。異常な区間は採用していません",
            vec!["Repetition".into()],
        ));
    }
    Ok(Some(directory.join("result.json")))
}

#[cfg(test)]
mod tests;
