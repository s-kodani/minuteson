use super::*;

fn segments(texts: &[&str], step: i64) -> Vec<Segment> {
    texts
        .iter()
        .enumerate()
        .map(|(i, text)| Segment {
            start_us: i as i64 * step,
            end_us: (i as i64 + 1) * step,
            text: (*text).into(),
        })
        .collect()
}
#[test]
fn repeated_sentences_segments_and_alternating_cycles_are_detected_without_editing_text() {
    let phrase = "無条件な本文置換ではありません。";
    for original in [
        segments(&[phrase, phrase, phrase], 4_000_000),
        segments(&[&phrase.repeat(3)], 20_000_000),
        segments(
            &[
                "この項目を確認します。",
                "次の項目へ進みます。",
                "この項目を確認します。",
                "次の項目へ進みます。",
                "この項目を確認します。",
                "次の項目へ進みます。",
            ],
            2_000_000,
        ),
        segments(&[&"本日の説明を開始します".repeat(5)], 10_000_000),
        segments(
            &[
                " ALPHA Beta.",
                "alpha beta!",
                "ALPHA BETA?",
                "alpha beta.",
                "alpha beta!",
                "ALPHA BETA?",
            ],
            3_000_000,
        ),
    ] {
        let copy = original.clone();
        assert_eq!(reasons(&original), vec![Reason::Repetition]);
        assert_eq!(original, copy);
    }
}
#[test]
fn short_responses_two_repeats_and_distinct_speech_are_not_rejected() {
    for original in [
        segments(&["はい"; 12], 10_000_000),
        segments(
            &["次の資料を確認します。", "次の資料を確認します。"],
            15_000_000,
        ),
        segments(
            &[
                "次の資料を確認します。",
                "質問について説明します。",
                "以上で会議を終了します。",
            ],
            15_000_000,
        ),
    ] {
        assert!(reasons(&original).is_empty());
    }
    // Three real repeated instructions may trigger a retry, but are never deleted.
    let real = segments(&["安全を確認してください。"; 3], 5_000_000);
    assert_eq!(reasons(&real), vec![Reason::Repetition]);
    assert_eq!(real.len(), 3);
}
