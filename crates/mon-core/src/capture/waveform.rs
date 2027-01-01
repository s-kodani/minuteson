//! 録音の波形表示に使う、入力ごとの一定幅の区間。合成処理が受け付けた音声と、
//! 無音として時刻を進めた範囲だけから作る読み取り専用の集計で、保存用 WAV の内容や
//! 保存の進み具合には影響されない。
use std::collections::{BTreeMap, VecDeque};

/// 1区間のフレーム数（16 kHz で 250ms）。区間番号 `n` は `[n * 4000, (n + 1) * 4000)`。
pub const WAVEFORM_BIN_FRAMES: u64 = 4000;
/// 1区間の長さ（ミリ秒）。
pub const WAVEFORM_BIN_MILLISECONDS: u64 = WAVEFORM_BIN_FRAMES / 16;
/// 保持する確定済み区間の数。
pub const WAVEFORM_BINS: usize = 120;
/// その入力の音声も無音もない区間。
pub const WAVEFORM_GAP: i16 = -2;
/// 再生がなく音声が届かなかった区間。PC 音声だけが取る。
pub const WAVEFORM_QUIET: i16 = -1;
/// 確定を待つ区間の保持数の上限。受け付けた音声の量は合成処理が別に制限するので、
/// 通常は届かない。
const MAX_PENDING_BINS: usize = 8192;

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

/// 受け付けた音声を区間ごとに集計し、`settle_to` で区間番号の順に確定する。
/// 確定した区間は以後変わらず、確定済みの区間へ届いた値は捨てる。
#[derive(Default)]
pub(crate) struct WaveformBins {
    /// 確定済みの区間（マイク、PC 音声）。末尾が区間 `open - 1`。
    ring: VecDeque<[i16; 2]>,
    /// 確定していない最小の区間番号。
    open: u64,
    /// 未確定の区間の、入力ごとの最大振幅（0..=1）。音声を受け付けた区間だけが入る。
    peaks: BTreeMap<u64, [Option<f64>; 2]>,
}

impl WaveformBins {
    /// 受け付けた1サンプル。`value` は PCM16 尺度の値。
    pub(crate) fn record(&mut self, lane: usize, bin: u64, value: f64) {
        if bin < self.open
            || (self.peaks.len() >= MAX_PENDING_BINS && !self.peaks.contains_key(&bin))
        {
            return;
        }
        let level = (value.abs() / 32768.0).min(1.0);
        let peak = &mut self.peaks.entry(bin).or_default()[lane];
        *peak = Some(peak.map_or(level, |peak| peak.max(level)));
    }

    /// 区間 `target` より前をすべて確定する。音声がなかった入力は空白
    /// （`WAVEFORM_GAP`）にし、PC 音声は `quiet(区間番号)` が真なら無音にする。
    pub(crate) fn settle_to(&mut self, target: u64, mut quiet: impl FnMut(u64) -> bool) {
        if target <= self.open {
            return;
        }
        // 長い飛びは区間番号だけを進め、保持する分だけを確定する。
        if target - self.open > WAVEFORM_BINS as u64 {
            self.ring.clear();
            self.open = target - WAVEFORM_BINS as u64;
            self.peaks = self.peaks.split_off(&self.open);
        }
        let level = |peak: f64| (peak * 1000.0).ceil().clamp(0.0, 1000.0) as i16;
        while self.open < target {
            let [microphone, system] = self.peaks.remove(&self.open).unwrap_or_default();
            let silent = if system.is_none() && quiet(self.open) {
                WAVEFORM_QUIET
            } else {
                WAVEFORM_GAP
            };
            self.push([
                microphone.map_or(WAVEFORM_GAP, level),
                system.map_or(silent, level),
            ]);
        }
    }

    /// 確定していない最小の区間番号。
    pub(crate) fn open(&self) -> u64 {
        self.open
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

    const MIC: usize = 0;
    const PC: usize = 1;

    fn snapshot(bins: &WaveformBins) -> WaveformSnapshot {
        bins.snapshot(Some(0), None)
    }

    fn settle(bins: &mut WaveformBins, target: u64) {
        bins.settle_to(target, |_| false);
    }

    #[test]
    fn bin_values_take_lane_maximum() {
        let mut bins = WaveformBins::default();
        bins.record(MIC, 0, 100.0);
        bins.record(MIC, 0, -16384.0);
        bins.record(MIC, 0, 0.0);
        // フィルター後の値が PCM16 の範囲を超えても、区間の値は上限で止める。
        bins.record(MIC, 1, -32768.0);
        bins.record(PC, 1, 40000.0);
        settle(&mut bins, 2);
        let result = snapshot(&bins);
        assert_eq!(result.microphone, [500, 1000]);
        assert_eq!(result.system, [WAVEFORM_GAP, 1000]);
    }

    #[test]
    fn tiny_nonzero_rounds_up_and_zero_stays_zero() {
        let mut bins = WaveformBins::default();
        bins.record(MIC, 0, 1.0);
        bins.record(MIC, 0, 0.0);
        bins.record(MIC, 1, 0.0);
        settle(&mut bins, 2);
        assert_eq!(snapshot(&bins).microphone, [1, 0]);
    }

    #[test]
    fn quiet_only_for_system_without_audio() {
        let mut bins = WaveformBins::default();
        // 区間 0 は無音の範囲だけ。区間 1 は PC 音声が 0 の値で届いた。
        // 区間 2 はマイクだけに音声があり、PC 音声側は無音の範囲にある。
        bins.record(PC, 1, 0.0);
        bins.record(MIC, 2, 16384.0);
        bins.settle_to(4, |bin| bin < 3);
        let result = snapshot(&bins);
        assert_eq!(
            result.system,
            [WAVEFORM_QUIET, 0, WAVEFORM_QUIET, WAVEFORM_GAP]
        );
        // マイクは無音の範囲があっても空白のまま。
        assert_eq!(
            result.microphone,
            [WAVEFORM_GAP, WAVEFORM_GAP, 500, WAVEFORM_GAP]
        );
    }

    #[test]
    fn partial_bin_is_not_published() {
        let mut bins = WaveformBins::default();
        bins.record(MIC, 0, 16384.0);
        settle(&mut bins, 0);
        let result = snapshot(&bins);
        assert_eq!(result.first_bin, 0);
        assert!(result.microphone.is_empty() && result.system.is_empty());
        settle(&mut bins, 1);
        let result = snapshot(&bins);
        assert_eq!((result.microphone.len(), result.system.len()), (1, 1));
    }

    #[test]
    fn ring_keeps_latest_120_and_jumps_over_long_omission() {
        let mut bins = WaveformBins::default();
        settle(&mut bins, 200);
        let result = snapshot(&bins);
        assert!(result.microphone.len() <= WAVEFORM_BINS);
        assert_eq!(result.microphone.len(), result.system.len());
        assert_eq!(result.first_bin, 200 - result.microphone.len() as u64);
        assert!(result
            .microphone
            .iter()
            .chain(&result.system)
            .all(|value| *value == WAVEFORM_GAP));
        // 数日分の飛びでも、保持する区間は上限のまま番号だけが進む。
        let far = 4 * 86_400 * 4;
        bins.record(MIC, 200, 16384.0);
        settle(&mut bins, far);
        let result = snapshot(&bins);
        assert_eq!(result.microphone.len(), WAVEFORM_BINS);
        assert_eq!(result.first_bin, far - WAVEFORM_BINS as u64);
        assert!(result.microphone.iter().all(|value| *value == WAVEFORM_GAP));
    }

    #[test]
    fn audio_far_ahead_survives_until_its_bin_is_settled() {
        let mut bins = WaveformBins::default();
        bins.record(MIC, 5000, 16384.0);
        settle(&mut bins, 5100);
        let result = snapshot(&bins);
        assert_eq!(result.first_bin, 4980);
        assert_eq!(result.microphone[20], 500);
        assert_eq!(
            result.microphone.iter().filter(|v| **v >= 0).count(),
            1,
            "{:?}",
            result.microphone
        );
    }

    #[test]
    fn audio_for_a_settled_bin_is_dropped() {
        let mut bins = WaveformBins::default();
        bins.record(MIC, 0, 16384.0);
        settle(&mut bins, 2);
        bins.record(MIC, 0, 32767.0);
        bins.record(MIC, 1, 32767.0);
        settle(&mut bins, 3);
        assert_eq!(
            snapshot(&bins).microphone,
            [500, WAVEFORM_GAP, WAVEFORM_GAP]
        );
    }

    #[test]
    fn pending_bins_are_bounded() {
        let mut bins = WaveformBins::default();
        for bin in 0..MAX_PENDING_BINS as u64 + 10 {
            bins.record(MIC, bin, 1.0);
        }
        assert_eq!(bins.peaks.len(), MAX_PENDING_BINS);
        // 保持している区間への加算は上限に達していても受け付ける。
        bins.record(MIC, 0, 32767.0);
        settle(&mut bins, 1);
        assert_eq!(snapshot(&bins).microphone, [1000]);
    }

    #[test]
    fn published_values_never_change() {
        let mut bins = WaveformBins::default();
        bins.record(MIC, 0, 16384.0);
        bins.record(PC, 0, 8192.0);
        settle(&mut bins, 1);
        let first = snapshot(&bins);
        bins.record(MIC, 1, 32767.0);
        bins.record(PC, 1, 0.0);
        // 確定済みの区間へ遅れて届いた値は反映しない。
        bins.record(MIC, 0, 32767.0);
        bins.settle_to(10, |bin| bin == 1);
        let later = snapshot(&bins);
        assert_eq!(later.first_bin, 0);
        assert_eq!(later.microphone.len(), 10);
        assert_eq!((first.microphone[0], first.system[0]), (500, 250));
        assert_eq!(later.microphone[0], first.microphone[0]);
        assert_eq!(later.system[0], first.system[0]);
        assert_eq!((later.microphone[1], later.system[1]), (1000, 0));
    }
}
