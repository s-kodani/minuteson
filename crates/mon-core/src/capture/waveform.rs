//! 録音の波形表示に使う、入力ごとの一定幅の区間。保存用 WAV へ書いたフレームと
//! 省略した範囲だけから作る読み取り専用の集計で、WAV の内容には影響しない。
use std::collections::VecDeque;

/// 1区間のフレーム数（16 kHz で 250ms）。区間番号 `n` は `[n * 4000, (n + 1) * 4000)`。
pub const WAVEFORM_BIN_FRAMES: u64 = 4000;
/// 保持する確定済み区間の数。
pub const WAVEFORM_BINS: usize = 120;
/// その入力の音声も無音もない区間。
pub const WAVEFORM_GAP: i16 = -2;
/// 再生がなく音声が届かなかった区間。PC 音声だけが取る。
pub const WAVEFORM_QUIET: i16 = -1;

/// 確定済みの区間の写し。値は 0..=1000（最大振幅の千分率）、`WAVEFORM_QUIET`、
/// `WAVEFORM_GAP` のいずれか。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaveformSnapshot {
    pub origin_ns: Option<i64>,
    /// `microphone[0]` と `system[0]` の区間番号。
    pub first_bin: u64,
    pub microphone: Vec<i16>,
    pub system: Vec<i16>,
    /// 最新の無音範囲の終わり。
    pub quiet_through_ns: Option<i64>,
}

/// フレームは時刻の増加順に渡す。区間の終わりを越えた時点でその区間は確定し、
/// 以後は変わらない。
#[derive(Default)]
pub(crate) struct WaveformBins {
    /// 確定済みの区間（マイク、PC 音声）。末尾が区間 `open - 1`。
    ring: VecDeque<[i16; 2]>,
    /// 集計中の区間番号。
    open: u64,
    /// 集計中の区間で、coverage があるフレームの最大振幅（0..=1）。
    peaks: [Option<f64>; 2],
    /// 集計中の区間に、PC 音声の無音フレームがある。
    quiet: bool,
}

impl WaveformBins {
    /// WAV に書いた1フレーム。`mask` は coverage、`values` は合成前の入力ごとの
    /// PCM16 尺度の値。
    pub(crate) fn record_frame(
        &mut self,
        frame: u64,
        mask: u32,
        values: [Option<f64>; 2],
        system_quiet: bool,
    ) {
        self.skip_to(frame);
        for (lane, value) in values.into_iter().enumerate() {
            if let Some(value) = value.filter(|_| mask & (1 << lane) != 0) {
                let level = (value.abs() / 32768.0).min(1.0);
                self.peaks[lane] = Some(self.peaks[lane].map_or(level, |peak| peak.max(level)));
            }
        }
        self.quiet |= system_quiet && mask & 2 == 0;
        self.skip_to(frame + 1);
    }

    /// `frame` より前のフレームをすべて終えたことにする。その間に記録がない区間は
    /// 空白（`WAVEFORM_GAP`）で確定する。
    pub(crate) fn skip_to(&mut self, frame: u64) {
        let target = frame / WAVEFORM_BIN_FRAMES;
        if target <= self.open {
            return;
        }
        let level = |peak: f64| (peak * 1000.0).ceil().clamp(0.0, 1000.0) as i16;
        let silent = if self.quiet {
            WAVEFORM_QUIET
        } else {
            WAVEFORM_GAP
        };
        let [microphone, system] = std::mem::take(&mut self.peaks);
        self.quiet = false;
        self.push([
            microphone.map_or(WAVEFORM_GAP, level),
            system.map_or(silent, level),
        ]);
        // 長い省略は区間番号だけを進め、保持する分の空白を作る。
        if target - self.open > WAVEFORM_BINS as u64 {
            self.ring.clear();
            self.open = target - WAVEFORM_BINS as u64;
        }
        while self.open < target {
            self.push([WAVEFORM_GAP; 2]);
        }
    }

    fn push(&mut self, bin: [i16; 2]) {
        if self.ring.len() == WAVEFORM_BINS {
            self.ring.pop_front();
        }
        self.ring.push_back(bin);
        self.open += 1;
    }

    pub(crate) fn snapshot(
        &self,
        origin_ns: Option<i64>,
        quiet_through_ns: Option<i64>,
    ) -> WaveformSnapshot {
        WaveformSnapshot {
            origin_ns,
            first_bin: self.open - self.ring.len() as u64,
            microphone: self.ring.iter().map(|bin| bin[0]).collect(),
            system: self.ring.iter().map(|bin| bin[1]).collect(),
            quiet_through_ns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;

    fn record(
        bins: &mut WaveformBins,
        frames: Range<u64>,
        mask: u32,
        values: [Option<f64>; 2],
        system_quiet: bool,
    ) {
        for frame in frames {
            bins.record_frame(frame, mask, values, system_quiet);
        }
    }

    fn snapshot(bins: &WaveformBins) -> WaveformSnapshot {
        bins.snapshot(Some(0), None)
    }

    #[test]
    fn frame_values_take_lane_maximum() {
        let mut bins = WaveformBins::default();
        bins.record_frame(0, 1, [Some(100.0), None], false);
        bins.record_frame(1, 1, [Some(-16384.0), None], false);
        record(&mut bins, 2..4000, 1, [Some(0.0), None], false);
        // フィルター後の値が PCM16 の範囲を超えても、区間の値は上限で止める。
        record(
            &mut bins,
            4000..8000,
            3,
            [Some(-32768.0), Some(40000.0)],
            false,
        );
        let result = snapshot(&bins);
        assert_eq!(result.microphone, [500, 1000]);
        assert_eq!(result.system, [WAVEFORM_GAP, 1000]);
    }

    #[test]
    fn tiny_nonzero_rounds_up_and_zero_stays_zero() {
        let mut bins = WaveformBins::default();
        bins.record_frame(0, 1, [Some(1.0), None], false);
        record(&mut bins, 1..4000, 1, [Some(0.0), None], false);
        record(&mut bins, 4000..8000, 1, [Some(0.0), None], false);
        assert_eq!(snapshot(&bins).microphone, [1, 0]);
    }

    #[test]
    fn quiet_only_for_system_without_coverage() {
        let mut bins = WaveformBins::default();
        record(&mut bins, 0..4000, 0, [None, None], true);
        // PC 音声の coverage が1フレームでもあれば、無音ではなく音声の値にする。
        record(&mut bins, 4000..7999, 0, [None, None], true);
        bins.record_frame(7999, 2, [None, Some(0.0)], true);
        // 無音のフレームが1つだけでも、coverage がなければ無音にする。
        record(&mut bins, 8000..11999, 1, [Some(16384.0), None], false);
        bins.record_frame(11999, 1, [Some(16384.0), None], true);
        record(&mut bins, 12000..16000, 0, [None, None], false);
        let result = snapshot(&bins);
        assert_eq!(
            result.system,
            [WAVEFORM_QUIET, 0, WAVEFORM_QUIET, WAVEFORM_GAP]
        );
        assert_eq!(
            result.microphone,
            [WAVEFORM_GAP, WAVEFORM_GAP, 500, WAVEFORM_GAP]
        );
    }

    #[test]
    fn partial_bin_is_not_published() {
        let mut bins = WaveformBins::default();
        record(&mut bins, 0..3999, 1, [Some(16384.0), None], false);
        let result = snapshot(&bins);
        assert_eq!(result.first_bin, 0);
        assert!(result.microphone.is_empty() && result.system.is_empty());
        bins.record_frame(3999, 1, [Some(16384.0), None], false);
        let result = snapshot(&bins);
        assert_eq!((result.microphone.len(), result.system.len()), (1, 1));
    }

    #[test]
    fn ring_keeps_latest_120_and_jumps_over_long_omission() {
        let mut bins = WaveformBins::default();
        bins.skip_to(200 * WAVEFORM_BIN_FRAMES);
        let result = snapshot(&bins);
        assert!(result.microphone.len() <= WAVEFORM_BINS);
        assert_eq!(result.microphone.len(), result.system.len());
        assert_eq!(result.first_bin, 200 - result.microphone.len() as u64);
        assert!(result
            .microphone
            .iter()
            .chain(&result.system)
            .all(|value| *value == WAVEFORM_GAP));
        // 数日分の省略でも、保持する区間は上限のまま番号だけが進む。
        let far = 4 * 86_400 * 4;
        record(
            &mut bins,
            200 * WAVEFORM_BIN_FRAMES..201 * WAVEFORM_BIN_FRAMES,
            1,
            [Some(16384.0), None],
            false,
        );
        bins.skip_to(far * WAVEFORM_BIN_FRAMES);
        let result = snapshot(&bins);
        assert_eq!(result.microphone.len(), WAVEFORM_BINS);
        assert_eq!(result.first_bin, far - WAVEFORM_BINS as u64);
        assert!(result.microphone.iter().all(|value| *value == WAVEFORM_GAP));
    }

    #[test]
    fn omission_keeps_audio_already_written_in_a_partial_bin() {
        let mut bins = WaveformBins::default();
        record(&mut bins, 0..10, 1, [Some(16384.0), None], false);
        bins.skip_to(2 * WAVEFORM_BIN_FRAMES + 100);
        assert_eq!(snapshot(&bins).microphone, [500, WAVEFORM_GAP]);
        record(
            &mut bins,
            2 * WAVEFORM_BIN_FRAMES + 100..3 * WAVEFORM_BIN_FRAMES,
            1,
            [Some(8192.0), None],
            false,
        );
        assert_eq!(snapshot(&bins).microphone, [500, WAVEFORM_GAP, 250]);
    }

    #[test]
    fn published_values_never_change() {
        let mut bins = WaveformBins::default();
        record(&mut bins, 0..4000, 3, [Some(16384.0), Some(8192.0)], false);
        let first = snapshot(&bins);
        record(&mut bins, 4000..8000, 3, [Some(32767.0), Some(0.0)], true);
        bins.skip_to(10 * WAVEFORM_BIN_FRAMES);
        let later = snapshot(&bins);
        assert_eq!(later.first_bin, 0);
        assert_eq!(later.microphone.len(), 10);
        assert_eq!((first.microphone[0], first.system[0]), (500, 250));
        assert_eq!(later.microphone[0], first.microphone[0]);
        assert_eq!(later.system[0], first.system[0]);
        assert_eq!((later.microphone[1], later.system[1]), (1000, 0));
    }
}
