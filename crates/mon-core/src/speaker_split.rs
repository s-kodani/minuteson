//! 1つの発言の中で話者が交代したとき、交代の位置で発言を分ける規則。
//!
//! 文字起こしは音の切れ目で発言を区切るため、間を置かずに話者が替わると、2人の言葉が
//! 1つの発言に入る。話者分離の区間から交代の時刻を求め、文字ごとの時刻
//! （[`crate::char_times`]）で本文のどこにあたるかを決める。

use crate::char_times::{CharTimes, TimeSource};
use std::ops::Range;

/// これより短く話しただけの話者では発言を分けない（マイクロ秒）。
///
/// 相づちや、話者分離が短く取り違えた区間で本文が細かく切れるのを防ぐ。公開の会議音声
/// （AMI、2会議）での試算では、違う話者に付いた語は0.3秒で15.0%、1.0秒で9.2%、1.5秒で8.2%だった。
pub const MIN_TURN_US: i64 = 1_000_000;

/// 分けた発言。範囲はどれも元の発言に対するもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// 本文のバイト範囲。前後の空白は含めない。
    pub text: Range<usize>,
    /// 空白を除いた文字の範囲（[`CharTimes`] の位置）。
    pub letters: Range<usize>,
    pub start_us: i64,
    pub end_us: i64,
}

/// 空白で語を区切る文字（ラテン文字と数字）。語の途中では分けない。
pub fn word_edge(c: char) -> bool {
    c.is_numeric()
        || c.is_alphabetic()
            && matches!(c as u32,
        0x41..=0x7a | 0xc0..=0x2af | 0x1e00..=0x1eff | 0xa720..=0xa7ff |
        0xab30..=0xab6f | 0xff21..=0xff5a | 0x10780..=0x107bf | 0x1df00..=0x1dfff)
}

fn closing(c: char) -> bool {
    matches!(
        c,
        '。' | '、' | '！' | '？' | '!' | '?' | ',' | '.' | '」' | '』' | '）' | ')'
    )
}

fn ends_sentence(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '!' | '?' | '.')
}

/// 話者の交代。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    /// 前の話者が話し終えた時刻と、次の話者が話し始めた時刻の中間。
    at_us: i64,
    /// 2人が重なって話した範囲（次の話者の開始から前の話者の終了まで）。
    overlap: Option<(i64, i64)>,
}

/// 発言の範囲 `[start_us, end_us)` で話者が交代する時刻を求める。
///
/// 1人だけが話している時間をつないで話者の順番を作り、[`MIN_TURN_US`] 未満の話者を除く。
/// 交代の時刻は、前の話者が話し終えた時刻と次の話者が話し始めた時刻の中間。この2人の
/// 区間だけで決め、同時に話している3人目の区間では動かさない。
/// ほかの人の話に重なっただけの話者では分けない。
fn changes<K: Ord + Clone>(turns: &[(K, i64, i64)], start_us: i64, end_us: i64) -> Vec<Change> {
    let clipped: Vec<_> = turns
        .iter()
        .map(|(speaker, start, end)| (speaker, *start.max(&start_us), *end.min(&end_us)))
        .filter(|(_, start, end)| start < end)
        .collect();
    let mut edges: Vec<i64> = clipped
        .iter()
        .flat_map(|(_, start, end)| [*start, *end])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let mut alone: Vec<(&K, i64, i64)> = Vec::new();
    for edge in edges.windows(2) {
        let mut active = clipped
            .iter()
            .filter(|(_, start, end)| *start <= edge[0] && *end >= edge[1])
            .map(|(speaker, _, _)| *speaker);
        let Some(speaker) = active.next() else {
            continue;
        };
        if active.any(|other| other != speaker) {
            continue;
        }
        match alone.last_mut().filter(|last| last.0 == speaker) {
            Some(last) => last.2 = edge[1],
            None => alone.push((speaker, edge[0], edge[1])),
        }
    }
    let long: Vec<_> = (0..alone.len())
        .filter(|&index| {
            // 前後の話者と重なって話した時間も、その話者が話した時間に数える。
            let from = index.checked_sub(1).map_or(start_us, |i| alone[i].2);
            let to = alone.get(index + 1).map_or(end_us, |next| next.1);
            let speaker = alone[index].0;
            let own = clipped.iter().filter(|(other, _, _)| *other == speaker);
            crate::speaker_share::speaking_us(own.copied(), from, to)
                .get(&speaker)
                .is_some_and(|spoken| *spoken >= MIN_TURN_US)
        })
        .map(|index| alone[index])
        .collect();
    long.windows(2)
        .filter(|pair| pair[0].0 != pair[1].0)
        .map(|pair| {
            // 前の話者が1人で話し終えてから、次の話者が1人で話し始めるまでの間を見る。
            let ((previous, _, from), (next, to, _)) = (pair[0], pair[1]);
            let near: Vec<_> = clipped
                .iter()
                .filter(|(_, start, end)| *start <= to && *end >= from)
                .collect();
            let ended = near.iter().filter(|turn| turn.0 == previous);
            let ended = ended.map(|turn| turn.2.min(to)).max().unwrap_or(from);
            let began = near.iter().filter(|turn| turn.0 == next);
            let began = began.map(|turn| turn.1.max(from)).min().unwrap_or(to);
            Change {
                at_us: ended + (began - ended) / 2,
                overlap: (began < ended).then_some((began, ended)),
            }
        })
        .collect()
}

/// モデルが付ける時刻のずれの補正（マイクロ秒）と、文字の間へ寄せるか。
///
/// 公開音声（FLEURS）をつないだ日本語の会話での測定による。Haas は次の話者の最初の文字が
/// 実際の声より約0.23秒遅く、SenseVoice はほぼ同じ、ReazonSpeech は約0.26秒早い。
/// ReazonSpeech は文字ごとのばらつきも大きいので、近くの間（句読点か時刻の空き）へ寄せる。
fn correction(source: TimeSource) -> (i64, bool) {
    match source {
        TimeSource::ReazonSpeech => (-100_000, true),
        TimeSource::SenseVoice => (0, false),
        TimeSource::Haas => (100_000, false),
    }
}

const SNAP_LETTERS: usize = 6;
const SNAP_US: i64 = 300_000;

/// 話者の交代 `turns`（話者・開始・終了）で発言を分ける。分けないときは空を返す。
///
/// 2人が重なって話している間は、どの文字がどちらの言葉かを時刻だけでは決められない。
/// 重なりの中に文の終わりがあれば、そこで分ける。
pub fn split<K: Ord + Clone>(
    text: &str,
    times: &CharTimes,
    turns: &[(K, i64, i64)],
    start_us: i64,
    end_us: i64,
) -> Vec<Part> {
    // 文字と、その前に空白があるか。
    let mut letters: Vec<(usize, char, bool)> = Vec::new();
    let mut spaced = true;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            spaced = true;
        } else {
            letters.push((at, c, spaced));
            spaced = false;
        }
    }
    let times_us: Vec<i64> = times.offsets_us().map(|offset| start_us + offset).collect();
    if letters.len() != times_us.len() {
        return Vec::new();
    }
    let count = letters.len();
    let within_word = |at: usize| {
        at > 0
            && at < count
            && !letters[at].2
            && word_edge(letters[at - 1].1)
            && word_edge(letters[at].1)
    };
    let (offset, snap) = correction(times.source());
    // 重なりの中にある文の終わりのうち、中間に最も近い位置と、次の文が始まる時刻。
    let sentence_end = |change: &Change| {
        let (began, ended) = change.overlap?;
        (1..count)
            .filter(|&at| {
                let (_, next, spaced) = letters[at];
                let last = letters[..at]
                    .iter()
                    .rev()
                    .map(|letter| letter.1)
                    .take_while(|c| closing(*c))
                    .find(|c| ends_sentence(*c));
                // 数字や略語の中の「.」は文の終わりではない。
                !closing(next) && last.is_some_and(|c| c != '.' || spaced)
            })
            // 文の終わりから次の文の始まりまでの間が、重なりにかかっていればよい。
            .filter(|&at| times_us[at] - offset >= began && times_us[at - 1] - offset <= ended)
            .map(|at| (at, (times_us[at] - offset).min(ended)))
            .min_by_key(|(_, time)| (time - change.at_us).abs())
    };
    let mut cuts: Vec<(usize, i64)> = Vec::new();
    for change in changes(turns, start_us, end_us) {
        if let Some((at, time)) = sentence_end(&change) {
            if at > cuts.last().map_or(0, |cut| cut.0) {
                cuts.push((at, time));
            }
            continue;
        }
        let change = change.at_us;
        let target = change + offset;
        let mut at = times_us.partition_point(|time| *time < target);
        if snap && at > 0 && at < count {
            let score = |at: usize| {
                let gap = times_us[at] - times_us[at - 1];
                let punctuation = i64::from(closing(letters[at - 1].1)) * 10_000_000
                    - i64::from(closing(letters[at].1)) * 20_000_000;
                gap * 10 - (times_us[at] - target).abs() * 4 + punctuation
            };
            let near = at.saturating_sub(SNAP_LETTERS).max(1)..(at + SNAP_LETTERS + 1).min(count);
            // 同点は前の位置にする。
            if let Some(best) = near
                .filter(|&at| (times_us[at] - target).abs() <= SNAP_US)
                .max_by_key(|&at| (score(at), std::cmp::Reverse(at)))
            {
                at = best;
            }
        }
        while at > 0 && at < count && closing(letters[at].1) {
            at += 1;
        }
        if within_word(at) {
            let before = (0..at).rev().find(|&at| !within_word(at)).unwrap_or(0);
            let after = (at..count).find(|&at| !within_word(at)).unwrap_or(count);
            at = if at - before <= after - at {
                before
            } else {
                after
            };
        }
        let previous = cuts.last().map_or(0, |cut| cut.0);
        if at > previous && at < count {
            cuts.push((at, change));
        }
    }
    if cuts.is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::with_capacity(cuts.len() + 1);
    let mut from = (0, start_us);
    for to in cuts.into_iter().chain([(count, end_us)]) {
        let (last, c, _) = letters[to.0 - 1];
        parts.push(Part {
            text: letters[from.0].0..last + c.len_utf8(),
            letters: from.0..to.0,
            start_us: from.1,
            end_us: to.1,
        });
        from = to;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000;

    /// 1文字ずつ `step` ごとに並ぶ時刻。
    fn even(source: TimeSource, text: &str, step: i64) -> CharTimes {
        let tokens: Vec<_> = text
            .split_inclusive(|_: char| true)
            .filter(|c| !c.trim().is_empty())
            .enumerate()
            .map(|(index, c)| (index as i64 * step, c))
            .collect();
        CharTimes::from_tokens(source, text, tokens).unwrap()
    }

    fn texts<'a>(text: &'a str, parts: &[Part]) -> Vec<&'a str> {
        parts.iter().map(|part| &text[part.text.clone()]).collect()
    }

    #[test]
    fn an_utterance_is_split_where_the_speaker_changes() {
        let text = "そうですか。わかりました";
        let times = even(TimeSource::SenseVoice, text, S / 2);
        // 2.8秒と3.0秒の中間で交代する。発言は録音の10秒から始まる。
        let turns = [("a", 9 * S, 12_800_000), ("b", 13 * S, 17 * S)];
        let parts = split(text, &times, &turns, 10 * S, 16 * S);
        assert_eq!(texts(text, &parts), ["そうですか。", "わかりました"]);
        assert_eq!(
            parts
                .iter()
                .map(|p| (p.start_us, p.end_us))
                .collect::<Vec<_>>(),
            [(10 * S, 12_900_000), (12_900_000, 16 * S)]
        );
        assert_eq!(parts[1].letters, 6..12);
    }

    #[test]
    fn brief_and_overlapped_speakers_do_not_split() {
        let changes = |turns: &[(&str, i64, i64)]| -> Vec<i64> {
            let changes = changes(turns, 0, 10 * S);
            changes.iter().map(|change| change.at_us).collect()
        };
        // 0.9秒の相づち。1.0秒なら前後で分ける。
        assert!(changes(&[
            ("a", 0, 4 * S),
            ("b", 4 * S, 4_900_000),
            ("a", 5 * S, 10 * S)
        ])
        .is_empty());
        assert_eq!(
            changes(&[("a", 0, 4 * S), ("b", 4 * S, 5 * S), ("a", 5 * S, 10 * S)]),
            [4 * S, 5 * S]
        );
        // 話している人に重なっただけ。
        assert!(changes(&[("a", 0, 10 * S), ("b", 3 * S, 6 * S)]).is_empty());
        // 重なりながらの交代は、重なりの中間。重なった時間も話した時間に数える。
        assert_eq!(
            changes(&[("a", 0, 6 * S), ("b", 5 * S, 6_500_000)]),
            [5_500_000]
        );
        // 短い話者を挟んだ交代は、前後の話者の中間で1回だけ。
        assert_eq!(
            changes(&[
                ("a", 0, 4 * S),
                ("c", 4 * S, 4_500_000),
                ("b", 5 * S, 10 * S)
            ]),
            [4_500_000]
        );
        // 3人目が次の話者に重なっていても、交代する2人の区間だけで決める。
        assert_eq!(
            changes(&[
                ("a", 0, 2_200_000),
                ("b", 2 * S, 6 * S),
                ("c", 2_100_000, 3_500_000)
            ]),
            [2_100_000]
        );
        // 3人目が前の話者に重なっているとき。
        assert_eq!(
            changes(&[
                ("a", 0, 4 * S),
                ("c", 2 * S, 4 * S),
                ("b", 4_400_000, 8 * S)
            ]),
            [4_200_000]
        );
        // 同じ話者の区間が分かれていても、交代ではない。
        assert!(changes(&[("a", 0, 4 * S), ("a", 5 * S, 10 * S)]).is_empty());
        assert!(changes(&[]).is_empty());
    }

    #[test]
    fn overlapping_speakers_are_split_at_the_end_of_a_sentence() {
        let overlap = [("a", 0, 6 * S), ("b", 3 * S, 9 * S)];
        let split_at = |source, text: &str, turns: &[(&str, i64, i64)]| {
            let parts = split(text, &even(source, text, S / 2), turns, 0, 9 * S);
            let parts = parts
                .iter()
                .map(|p| (text[p.text.clone()].to_owned(), p.end_us));
            parts.collect::<Vec<_>>()
        };
        let expect = |parts: &[(&str, i64)]| -> Vec<(String, i64)> {
            parts
                .iter()
                .map(|(text, end)| ((*text).to_owned(), *end))
                .collect()
        };
        // 重なりは3～6秒。中間の4.5秒ではなく、文の終わりで分け、時刻もそこに合わせる。
        assert_eq!(
            split_at(
                TimeSource::SenseVoice,
                "いただいて。あ、いえありがとう",
                &overlap
            ),
            expect(&[("いただいて。", 3 * S), ("あ、いえありがとう", 9 * S)])
        );
        assert_eq!(
            split_at(
                TimeSource::Haas,
                "いただいてた。あ、いえありがとう",
                &overlap
            ),
            expect(&[("いただいてた。", 3_400_000), ("あ、いえありがとう", 9 * S)])
        );
        // 文の終わりが2つあれば、中間に近いほう。閉じ括弧は前に残す。
        assert_eq!(
            split_at(
                TimeSource::SenseVoice,
                "「いただいて。」はい。ありがとう",
                &overlap
            ),
            expect(&[("「いただいて。」", 4 * S), ("はい。ありがとう", 9 * S)])
        );
        // 文の終わりが重なりの中にあれば、次の文が重なりの後に始まってもよい。
        assert_eq!(
            split_at(
                TimeSource::SenseVoice,
                "ではありがとう。あ、ごめんなさい",
                &[("a", 0, 3_800_000), ("b", 1_500_000, 9 * S)]
            ),
            expect(&[("ではありがとう。", 3_800_000), ("あ、ごめんなさい", 9 * S)])
        );
        // 重なりの外の文の終わり、読点、数字の中の点では動かさない。
        for text in [
            "はい。いただいて、ありがとうござ",
            "あいうえおか3.5かきくけこさし",
        ] {
            assert_eq!(
                split_at(TimeSource::SenseVoice, text, &overlap)[0].1,
                4_500_000
            );
        }
        // 重なっていなければ、間の中間のまま。
        let gap = [("a", 0, 3 * S), ("b", 6 * S, 9 * S)];
        assert_eq!(
            split_at(
                TimeSource::SenseVoice,
                "いただいて。あ、いえありがとう",
                &gap
            )[0]
            .1,
            4_500_000
        );
    }

    #[test]
    fn words_and_closing_punctuation_stay_with_the_earlier_part() {
        let text = "I agree, okay";
        let times = even(TimeSource::SenseVoice, text, S / 2);
        for (change, expected) in [
            // 「agree」の途中。近い語の端へ寄せる。
            (1_100_000, vec!["I", "agree, okay"]),
            (2_600_000, vec!["I agree,", "okay"]),
            // 句読点の直前。
            (3_000_000, vec!["I agree,", "okay"]),
        ] {
            let turns = [("a", 0, change), ("b", change, 6 * S)];
            let parts = split(text, &times, &turns, 0, 6 * S);
            assert_eq!(texts(text, &parts), expected, "{change}");
        }
        // 1語だけの発言は分けられない。
        let word = "understanding";
        let times = even(TimeSource::SenseVoice, word, S / 2);
        let turns = [("a", 0, 3 * S), ("b", 3 * S, 6 * S)];
        assert!(split(word, &times, &turns, 0, 6 * S).is_empty());
    }

    #[test]
    fn times_are_corrected_for_each_model() {
        // 0.1秒ごとの文字で、交代は1.55秒。
        let text = "あいうえおかきくけこさしすせそたちつてとなにぬねの";
        let turns = [("a", 0, 1_550_000), ("b", 1_550_000, 4 * S)];
        for (source, first) in [(TimeSource::SenseVoice, 16), (TimeSource::Haas, 17)] {
            let times = even(source, text, S / 10);
            let parts = split(text, &times, &turns, 0, 4 * S);
            assert_eq!(parts[0].letters, 0..first, "{source:?}");
        }
        // ReazonSpeech は、近くの句読点か間へ寄せる。
        let text = "はいはいそうです。はいわかりました";
        let times = even(TimeSource::ReazonSpeech, text, S / 8);
        let turns = [("a", 0, 1_450_000), ("b", 1_450_000, 4 * S)];
        let parts = split(text, &times, &turns, 0, 4 * S);
        assert_eq!(
            texts(text, &parts),
            ["はいはいそうです。", "はいわかりました"]
        );
    }

    #[test]
    fn a_change_without_text_on_one_side_does_not_split() {
        let text = "はい";
        let times = even(TimeSource::SenseVoice, text, S / 10);
        let turns = [("a", 0, 2 * S), ("b", 2 * S, 5 * S)];
        assert!(split(text, &times, &turns, 0, 5 * S).is_empty());
        // 時刻の数が本文と違うときも分けない。
        assert!(split("はい。", &times, &turns, 0, 5 * S).is_empty());
    }
}
