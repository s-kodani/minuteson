//! 文字起こしの1発言について、文字ごとの時刻を小さく保存する形式。
//!
//! 話者の交代で発言を分ける（[`crate::speaker_split`]）ときに使う。時刻は発言の開始からの
//! 相対値で、発言の本文（`recognized_text`）の空白を除いた1文字に1つ持つ。前の文字との差を
//! 10ミリ秒単位の可変長整数で書くので、ほとんどの文字は1バイトになる。
//!
//! 本文と文字数が合わない・読めない値は「時刻なし」として扱い、その発言は分けない。

use std::ops::Range;

const VERSION: u8 = 1;
const UNIT_US: i64 = 10_000;

/// 時刻を出したモデル。時刻のずれ方がモデルで違うため、時刻と一緒に保存する。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSource {
    ReazonSpeech = 1,
    SenseVoice = 2,
    Haas = 3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharTimes {
    source: TimeSource,
    /// 発言の開始からの時刻（10ミリ秒単位）。前の文字より小さくならない。
    units: Vec<i64>,
}

fn letters(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().filter(|c| !c.is_whitespace())
}

impl CharTimes {
    /// モデルが返した語（発言の開始からのマイクロ秒と文字）から作る。
    /// 語をつないだ文字が本文と違うときは `None`。
    pub fn from_tokens<'a>(
        source: TimeSource,
        text: &str,
        tokens: impl IntoIterator<Item = (i64, &'a str)>,
    ) -> Option<Self> {
        let mut expected = letters(text);
        let mut units = Vec::new();
        let mut last = 0;
        for (start_us, token) in tokens {
            last = last.max(start_us / UNIT_US);
            for letter in letters(token) {
                if expected.next() != Some(letter) {
                    return None;
                }
                units.push(last);
            }
        }
        (expected.next().is_none() && !units.is_empty()).then_some(Self { source, units })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.units.len() + 4);
        bytes.extend([VERSION, self.source as u8]);
        let mut put = |mut value: u64| loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                bytes.push(low);
                break;
            }
            bytes.push(low | 0x80);
        };
        // 分けた発言の先頭の文字は、発言の開始より少し早いことがある。
        let first = self.units.first().copied().unwrap_or(0);
        put(((first << 1) ^ (first >> 63)) as u64);
        for pair in self.units.windows(2) {
            put((pair[1] - pair[0]) as u64);
        }
        bytes
    }

    /// `text` の時刻として読む。形式か文字数が合わなければ `None`。
    pub fn decode(bytes: &[u8], text: &str) -> Option<Self> {
        let [VERSION, source, rest @ ..] = bytes else {
            return None;
        };
        let source = match source {
            1 => TimeSource::ReazonSpeech,
            2 => TimeSource::SenseVoice,
            3 => TimeSource::Haas,
            _ => return None,
        };
        let mut units: Vec<i64> = Vec::with_capacity(rest.len());
        let (mut value, mut shift) = (0_u64, 0);
        for byte in rest {
            // 5バイト（35ビット）は約10年分。それより長い値は壊れている。
            if shift > 28 {
                return None;
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 != 0 {
                shift += 7;
                continue;
            }
            units.push(match units.last() {
                Some(last) => last + value as i64,
                None => (value >> 1) as i64 ^ -((value & 1) as i64),
            });
            (value, shift) = (0, 0);
        }
        (shift == 0 && !units.is_empty() && units.len() == letters(text).count())
            .then_some(Self { source, units })
    }

    pub fn source(&self) -> TimeSource {
        self.source
    }

    /// 発言の開始からの時刻（マイクロ秒）。
    pub fn offsets_us(&self) -> impl ExactSizeIterator<Item = i64> + '_ {
        self.units.iter().map(|unit| unit * UNIT_US)
    }

    /// 文字の範囲を切り出し、`shift_us` だけ後ろから始まる発言の時刻にする。
    pub fn part(&self, range: Range<usize>, shift_us: i64) -> Self {
        Self {
            source: self.source,
            units: self.units[range]
                .iter()
                .map(|unit| unit - shift_us / UNIT_US)
                .collect(),
        }
    }

    /// 発言をつないだ時刻を作る。`parts` は、つないだ発言の開始から各発言の開始までの
    /// マイクロ秒と、各発言の時刻。違うモデルの時刻はつながない。
    pub fn joined(parts: &[(i64, Self)]) -> Option<Self> {
        let source = parts.first()?.1.source;
        let mut units: Vec<i64> = Vec::new();
        for (shift_us, times) in parts {
            if times.source != source {
                return None;
            }
            for unit in &times.units {
                let unit = unit + shift_us / UNIT_US;
                units.push(units.last().map_or(unit, |last| unit.max(*last)));
            }
        }
        Some(Self { source, units })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(text: &str, tokens: &[(i64, &str)]) -> Option<CharTimes> {
        CharTimes::from_tokens(TimeSource::Haas, text, tokens.iter().copied())
    }

    #[test]
    fn times_round_trip_in_about_one_byte_per_character() {
        let text = "今日は 晴れ。";
        let tokens = [(80_000, " 今日"), (400_000, "は"), (9_000_000, "晴れ。")];
        let value = times(text, &tokens).unwrap();
        assert_eq!(
            value.offsets_us().collect::<Vec<_>>(),
            [80_000, 80_000, 400_000, 9_000_000, 9_000_000, 9_000_000]
        );
        let bytes = value.encode();
        // 形式とモデルの2バイト、6文字、1.28秒を超える間で1バイト。
        assert_eq!(bytes.len(), 2 + 6 + 1);
        assert_eq!(CharTimes::decode(&bytes, text), Some(value));
    }

    #[test]
    fn times_that_do_not_belong_to_the_text_are_not_used() {
        assert!(times("今日は", &[(0, "今日")]).is_none());
        assert!(times("今日", &[(0, "今日は")]).is_none());
        assert!(times("今日", &[(0, "明日")]).is_none());
        assert!(times("", &[]).is_none());
        let bytes = times("今日", &[(0, "今日")]).unwrap().encode();
        assert!(CharTimes::decode(&bytes, "今日は").is_none());
        assert!(CharTimes::decode(&bytes[..3], "今日").is_none());
        for bad in [
            &[][..],
            &[2, 3, 0, 0],
            &[1, 9, 0, 0],
            &[1, 3, 0, 0x80],
            &[1, 3, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 1],
        ] {
            assert!(CharTimes::decode(bad, "今日").is_none(), "{bad:?}");
        }
    }

    #[test]
    fn parts_and_joined_utterances_keep_the_times_on_the_recording() {
        let whole = times(
            "今日は晴れ",
            &[(0, "今日"), (500_000, "は"), (900_000, "晴れ")],
        )
        .unwrap();
        // 2つ目の発言は1.0秒から始まる。先頭の文字はその0.1秒前。
        let (first, second) = (whole.part(0..3, 0), whole.part(3..5, 1_000_000));
        assert_eq!(second.offsets_us().next(), Some(-100_000));
        let second = CharTimes::decode(&second.encode(), "晴れ").unwrap();
        assert_eq!(
            CharTimes::joined(&[(0, first.clone()), (1_000_000, second)]),
            Some(whole)
        );
        let other = CharTimes {
            source: TimeSource::SenseVoice,
            ..first.clone()
        };
        assert!(CharTimes::joined(&[(0, first), (0, other)]).is_none());
        assert!(CharTimes::joined(&[]).is_none());
    }
}
