//! Single-WAV recording primitives. Native workers own acquisition, ordered
//! delivery and durable IO; none of these state machines performs file IO.
use super::waveform::{WaveformBins, WaveformSnapshot, WAVEFORM_BIN_FRAMES};
use super::{limits, request::valid_owner};
use crate::media::resampling::Filter;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

pub const RATE: u32 = 16_000;
pub const WAV_HEADER_BYTES: usize = 80;
/// Four-second live checkpoints must cross RIFF's 4 GiB boundary before this
/// count limit. The separate 32 MiB evidence budget remains enforced.
pub const MAX_CHECKPOINTS: u32 = 65_536;
pub const AUDIO_NAME: &str = "recording.wav";
pub const TIP_NAME: &str = "single-wav.json";
pub const MIX_POLICY: &str = "meeting_live_wav_pcm16_16000_interval_gain_v1";
const INVALID: &str = "invalid single WAV recording evidence";
const MAX_BLOCK: usize = 4096;
pub const MAX_CHECKPOINT_FRAMES: u64 = limits::CHECKPOINT_FRAMES + MAX_BLOCK as u64;
const MAX_HALO: usize = 1100;
const FRAME_NANOSECONDS: i64 = 1_000_000_000 / RATE as i64;
const RECORDING_GRACE_FRAMES: u64 = 5 * RATE as u64;
const MAX_CLOCK_LEAD_NANOSECONDS: i64 = 60_000_000_000;
const INVALID_CLOCK_HOLDBACK_NANOSECONDS: i64 = 250_000_000;

/// Reserve ds64's complete footprint from the start, keeping PCM at offset 80
/// when an initially ordinary RIFF crosses the 32-bit size limit.
pub fn header(frames: u64) -> Result<[u8; WAV_HEADER_BYTES], &'static str> {
    let bytes = frames.checked_mul(2).ok_or("WAV length overflow")?;
    let total = bytes.checked_add(80).ok_or("WAV length overflow")?;
    let riff = total - 8;
    let rf64 = riff > u64::from(u32::MAX);
    let mut result = [0u8; WAV_HEADER_BYTES];
    result[..4].copy_from_slice(if rf64 { b"RF64" } else { b"RIFF" });
    result[4..8].copy_from_slice(&(if rf64 { u32::MAX } else { riff as u32 }).to_le_bytes());
    result[8..12].copy_from_slice(b"WAVE");
    result[12..16].copy_from_slice(if rf64 { b"ds64" } else { b"JUNK" });
    result[16..20].copy_from_slice(&28u32.to_le_bytes());
    if rf64 {
        result[20..28].copy_from_slice(&riff.to_le_bytes());
        result[28..36].copy_from_slice(&bytes.to_le_bytes());
        result[36..44].copy_from_slice(&frames.to_le_bytes());
    }
    result[48..52].copy_from_slice(b"fmt ");
    result[52..56].copy_from_slice(&16u32.to_le_bytes());
    result[56..58].copy_from_slice(&1u16.to_le_bytes());
    result[58..60].copy_from_slice(&1u16.to_le_bytes());
    result[60..64].copy_from_slice(&RATE.to_le_bytes());
    result[64..68].copy_from_slice(&(RATE * 2).to_le_bytes());
    result[68..70].copy_from_slice(&2u16.to_le_bytes());
    result[70..72].copy_from_slice(&16u16.to_le_bytes());
    result[72..76].copy_from_slice(b"data");
    result[76..80].copy_from_slice(&(if rf64 { u32::MAX } else { bytes as u32 }).to_le_bytes());
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WavReceipt {
    pub schema_version: u32,
    pub owner_id: String,
    pub sequence: u32,
    pub frame_start: u64,
    pub frames: u64,
    pub capture_origin_nanoseconds: i64,
    #[serde(rename = "pcmSHA256")]
    pub pcm_sha256: String,
    #[serde(rename = "previousEntrySHA256")]
    pub previous_entry_sha256: Option<String>,
    /// Absolute output-frame intervals with no captured input. Receiving PCM
    /// whose values are zero does not create an interval here.
    #[serde(default)]
    pub missing_ranges: Vec<[u64; 2]>,
    /// Captured output-frame counts for microphone and system respectively.
    #[serde(default)]
    pub coverage_frames: [u64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_capture: Option<WavOmission>,
}

/// WAV に無音を書かなかった捕捉時刻の区間。直後の PCM は同じ WAV 位置から始まる。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WavOmission {
    pub frame: u64,
    pub start_nanoseconds: i64,
    pub end_nanoseconds: i64,
}

impl WavOmission {
    pub fn valid_at(self, frame: u64) -> bool {
        self.frame == frame
            && frame > 0
            && self.start_nanoseconds >= 0
            && self.end_nanoseconds > self.start_nanoseconds
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WavTip {
    pub schema_version: u32,
    pub owner_id: String,
    pub file_name: String,
    pub frames: u64,
    pub checkpoints: u32,
    #[serde(rename = "lastEntrySHA256")]
    pub last_entry_sha256: Option<String>,
    pub capture_origin_nanoseconds: Option<i64>,
    pub producer_closed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_omissions: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavPrefix {
    pub frames: u64,
    pub checkpoints: u32,
    pub metadata_bytes: u64,
    pub origin_nanoseconds: i64,
    pub last_hash: [u8; 32],
    pub owner: [u8; 36],
    pub has_omissions: bool,
}

impl Default for WavPrefix {
    fn default() -> Self {
        Self {
            frames: 0,
            checkpoints: 0,
            metadata_bytes: 0,
            origin_nanoseconds: 0,
            last_hash: [0; 32],
            owner: [0; 36],
            has_omissions: false,
        }
    }
}

impl WavTip {
    /// 最初の音声の時刻（`end` なら末尾の時刻、ns）。省略区間がある録音は
    /// WAV の位置と時刻が対応しないので返さない。
    pub fn audio_point(&self, end: bool) -> Option<u64> {
        if self.has_omissions {
            return None;
        }
        let start = u64::try_from(self.capture_origin_nanoseconds?).ok()?;
        if end {
            start.checked_add(self.frames.checked_mul(FRAME_NANOSECONDS as u64)?)
        } else {
            Some(start)
        }
    }
}

/// 確定記録のうち、音声の範囲を確定する項目。
pub struct WavRange<'a> {
    pub schema_version: u32,
    pub owner_id: &'a str,
    pub sequence: u32,
    pub frame_start: u64,
    pub frames: u64,
    pub pcm_sha256: &'a str,
    pub previous_entry_sha256: Option<&'a str>,
    pub omitted: bool,
}

impl WavRange<'_> {
    /// `checkpoints` 件・`frames` フレーム・末尾ハッシュ `previous` まで確定した
    /// `owner` の音声に続く範囲なら、確定後のフレーム数を返す。
    ///
    /// 書く側・録音中の確認・復旧で同じ条件を使う。時刻原点・欠損・取得数・省略区間の
    /// 中身は含めない。復旧はこれらが壊れていても音声を残し、診断情報を不明にする。
    pub fn end_after(
        &self,
        owner: &str,
        checkpoints: u32,
        frames: u64,
        previous: Option<&str>,
    ) -> Option<u64> {
        let end = frames
            .checked_add(self.frames)
            .filter(|end| *end <= limits::SAFE_INTEGER)?;
        // 0フレームは、音声の後で無音を省略した記録だけ。
        let empty_is_omission = self.frames > 0
            || (frames > 0 && self.omitted && self.pcm_sha256 == crate::hash::sha256_hex([]));
        (self.schema_version == 1
            && self.owner_id == owner
            && checkpoints < MAX_CHECKPOINTS
            && self.sequence == checkpoints + 1
            && self.frame_start == frames
            && self.frames <= MAX_CHECKPOINT_FRAMES
            && empty_is_omission
            && valid_hash(self.pcm_sha256)
            && self.previous_entry_sha256 == previous)
            .then_some(end)
    }
}

pub struct PreparedWavCommit {
    pub next: WavPrefix,
    pub tip: Vec<u8>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 確定記録のハッシュの表記（小文字の SHA-256）。
pub fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl WavPrefix {
    pub fn hash(&self) -> Option<String> {
        (self.checkpoints > 0).then(|| hex(&self.last_hash))
    }

    fn valid(&self) -> bool {
        if self.checkpoints == 0 {
            return *self == Self::default();
        }
        self.frames > 0
            && self.frames <= limits::SAFE_INTEGER
            && self.checkpoints <= MAX_CHECKPOINTS
            && self.metadata_bytes <= limits::MAX_METADATA_BYTES - limits::TIP_RESERVE_BYTES
            && self.origin_nanoseconds >= 0
            && std::str::from_utf8(&self.owner).is_ok_and(valid_owner)
    }

    pub fn tip(&self, owner: &str, closed: bool) -> Result<Vec<u8>, &'static str> {
        if !self.valid()
            || !valid_owner(owner)
            || (self.checkpoints > 0 && self.owner.as_slice() != owner.as_bytes())
        {
            return Err(INVALID);
        }
        serde_json::to_vec(&WavTip {
            schema_version: 1,
            owner_id: owner.to_owned(),
            file_name: AUDIO_NAME.into(),
            frames: self.frames,
            checkpoints: self.checkpoints,
            last_entry_sha256: self.hash(),
            capture_origin_nanoseconds: (self.checkpoints > 0).then_some(self.origin_nanoseconds),
            producer_closed: closed,
            has_omissions: self.has_omissions,
        })
        .map_err(|_| INVALID)
    }

    /// This only prepares evidence. Adopt `next` after PCM, receipt and tip
    /// have been synchronized in that order by the native save worker.
    pub fn prepare(&self, bytes: &[u8]) -> Result<PreparedWavCommit, &'static str> {
        let (next, receipt) = self.accept(bytes)?;
        let tip = next.tip(&receipt.owner_id, false)?;
        Ok(PreparedWavCommit { next, tip })
    }

    /// 次の確定記録を検査し、受け付けた後の状態と記録を返す。書く側と録音中の
    /// 確認が使う。PCM は呼び出し側が `pcmSHA256` と照合する。
    pub fn accept(&self, bytes: &[u8]) -> Result<(Self, WavReceipt), &'static str> {
        if !self.valid() || bytes.len() > limits::MAX_ENTRY_BYTES as usize {
            return Err(INVALID);
        }
        let receipt: WavReceipt = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        let frames = WavRange {
            schema_version: receipt.schema_version,
            owner_id: &receipt.owner_id,
            sequence: receipt.sequence,
            frame_start: receipt.frame_start,
            frames: receipt.frames,
            pcm_sha256: &receipt.pcm_sha256,
            previous_entry_sha256: receipt.previous_entry_sha256.as_deref(),
            omitted: receipt.omitted_capture.is_some(),
        }
        .end_after(
            &receipt.owner_id,
            self.checkpoints,
            self.frames,
            self.hash().as_deref(),
        )
        .ok_or(INVALID)?;
        let metadata_bytes = self
            .metadata_bytes
            .checked_add(bytes.len() as u64)
            .ok_or(INVALID)?;
        let mut previous_end = receipt.frame_start;
        for [start, end] in &receipt.missing_ranges {
            if *start < previous_end || *end <= *start || *end > frames {
                return Err(INVALID);
            }
            previous_end = *end;
        }
        if !valid_owner(&receipt.owner_id)
            || receipt
                .omitted_capture
                .is_some_and(|gap| !gap.valid_at(frames))
            || receipt.capture_origin_nanoseconds < 0
            || receipt
                .coverage_frames
                .iter()
                .any(|count| *count > receipt.frames)
            || metadata_bytes > limits::MAX_METADATA_BYTES - limits::TIP_RESERVE_BYTES
            || (self.checkpoints > 0
                && (self.owner.as_slice() != receipt.owner_id.as_bytes()
                    || self.origin_nanoseconds != receipt.capture_origin_nanoseconds))
        {
            return Err(INVALID);
        }
        header(frames)?;
        let mut owner = [0; 36];
        owner.copy_from_slice(receipt.owner_id.as_bytes());
        let next = Self {
            frames,
            checkpoints: receipt.sequence,
            metadata_bytes,
            origin_nanoseconds: receipt.capture_origin_nanoseconds,
            last_hash: Sha256::digest(bytes).into(),
            owner,
            has_omissions: self.has_omissions || receipt.omitted_capture.is_some(),
        };
        Ok((next, receipt))
    }
}

struct Span {
    first: u64,
    start: i64,
    end: i64,
    samples: Vec<i16>,
}

#[derive(Default)]
struct Lane {
    spans: VecDeque<Span>,
    received: u64,
    sequence: u64,
    epoch: u64,
    last_end: Option<i64>,
    through: i64,
    /// 直近に使った時刻補正フィルターの表。先頭が最も新しい。キーは (サンプル数, 幅)。
    filters: Vec<((usize, i64), Filter)>,
}

/// 入力の時計が揺れて補正の比が数通りを行き来しても、フィルターの表を作り直さずに済む数。
const FILTER_CACHE: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordingInputIssue {
    MixedFrontier,
    LaneOverlap,
    InvalidTime,
    FutureTime,
    ClockRatio,
    CapacityDropped,
}

#[derive(Debug, Eq, PartialEq)]
pub enum RecordingInputError {
    InvalidInput,
    Order,
    Capacity,
    Unavailable,
}

pub struct RecordingInput {
    pub discarded: usize,
    pub kept_from: Option<i64>,
    pub issue: Option<RecordingInputIssue>,
    pub through: i64,
}

pub struct PendingRecordingInput {
    pub lane: u32,
    pub samples: usize,
    pub start: i64,
    pub end: i64,
}

/// Ordered normalized PCM enters on one DSP owner; completed mixed blocks
/// leave through a borrowed callback for the independent native save worker.
pub struct LiveMixer {
    lanes: [Lane; 2],
    origin: Option<i64>,
    emitted: u64,
    capture_frame: u64,
    buffered_samples: usize,
    buffered_spans: usize,
    failed: bool,
    finished: bool,
    /// 受け付けた音声と無音の範囲の波形集計。保存の進み具合や WAV の内容には影響しない。
    waveform: WaveformBins,
    /// 波形の時刻原点。最初に受け付けた音声の開始時刻で一度だけ決め、動かさない。
    /// WAV の `origin` は最初の受け渡しまで早い側へずれることがあるので、両者は
    /// 別の値で、数十ミリ秒の差があり得る。この原点より前の音声は波形に入れない。
    waveform_origin: Option<i64>,
    /// PC 音声を無音として時刻を進めた範囲 `[開始, 終了)`（ns）。時刻順で重ならない。
    /// 波形の区間を確定した範囲は捨てる。
    quiet: VecDeque<(i64, i64)>,
    quiet_through: Option<i64>,
}

impl Default for LiveMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveMixer {
    pub fn new() -> Self {
        Self {
            lanes: [Lane::default(), Lane::default()],
            origin: None,
            emitted: 0,
            capture_frame: 0,
            buffered_samples: 0,
            buffered_spans: 0,
            failed: false,
            finished: false,
            waveform: WaveformBins::default(),
            waveform_origin: None,
            quiet: VecDeque::new(),
            quiet_through: None,
        }
    }

    pub fn push(
        &mut self,
        lane: u32,
        epoch: u64,
        sequence: u64,
        samples: &[i16],
        start: i64,
        end: i64,
    ) -> Result<(), &'static str> {
        let result = self.push_inner(lane, epoch, sequence, samples, start, end);
        if result.is_err() {
            self.failed = true;
        } else {
            self.settle_waveform();
        }
        result
    }

    /// 収録済みの区間を保持し、遅着した入力のうち重ならないサンプルを受け入れる。
    /// 時刻を信用できない入力はシーケンスだけ進め、確定位置や時刻原点には反映しない。
    pub fn push_recording(
        &mut self,
        lane: u32,
        epoch: u64,
        sequence: u64,
        samples: &[i16],
        start: i64,
        end: i64,
        observed: i64,
    ) -> Result<RecordingInput, RecordingInputError> {
        let result =
            self.push_recording_inner(lane, epoch, sequence, samples, start, end, observed);
        if result.is_err() {
            self.failed = true;
        } else {
            self.settle_waveform();
        }
        result
    }

    fn push_recording_inner(
        &mut self,
        lane: u32,
        epoch: u64,
        sequence: u64,
        samples: &[i16],
        start: i64,
        end: i64,
        observed: i64,
    ) -> Result<RecordingInput, RecordingInputError> {
        use RecordingInputError as Error;
        use RecordingInputIssue as Issue;

        if self.failed || self.finished {
            return Err(Error::Unavailable);
        }
        if lane > 1 || samples.is_empty() || samples.len() > MAX_BLOCK {
            return Err(Error::InvalidInput);
        }
        let source = &self.lanes[lane as usize];
        if source.sequence.checked_add(1) != Some(sequence) || epoch < source.epoch {
            return Err(Error::Order);
        }
        let count = samples.len();
        let (discarded, kept_from, issue) = self.admission(lane, count, start, end, observed);

        if let Some(start) = kept_from {
            if !self.permits_pcm(count - discarded) {
                // 排出先が詰まっている間も、受理済み音声と取得時刻を保持する。
                let source = &mut self.lanes[lane as usize];
                source.sequence = sequence;
                source.epoch = epoch;
                source.last_end = Some(end);
                source.through = source.through.max(end);
                return Ok(RecordingInput {
                    discarded: count,
                    kept_from: None,
                    issue: Some(Issue::CapacityDropped),
                    through: source.through,
                });
            }
            self.admit_pcm(lane, epoch, sequence, &samples[discarded..], start, end)
                .map_err(|_| Error::Capacity)?;
        } else {
            let other_through = self.lanes[1 - lane as usize].through;
            let source = &mut self.lanes[lane as usize];
            source.sequence = sequence;
            source.epoch = epoch;
            if matches!(
                issue,
                Some(Issue::InvalidTime | Issue::FutureTime | Issue::ClockRatio)
            ) {
                // 無効な時計が続いても、相手の入力と観測時刻が裏付ける範囲を混合できる。
                let observed_through = observed.saturating_sub(INVALID_CLOCK_HOLDBACK_NANOSECONDS);
                source.through = source.through.max(other_through.min(observed_through));
            }
        }
        Ok(RecordingInput {
            discarded,
            kept_from,
            issue,
            through: self.lanes[lane as usize].through,
        })
    }

    /// 時刻と合成済みの位置だけで決まる扱い。除くフレーム数、残る PCM の開始、理由を返す。
    fn admission(
        &self,
        lane: u32,
        count: usize,
        start: i64,
        end: i64,
        observed: i64,
    ) -> (usize, Option<i64>, Option<RecordingInputIssue>) {
        use RecordingInputIssue as Issue;

        let Some(width) = end
            .checked_sub(start)
            .filter(|&width| start >= 0 && width > 0)
        else {
            return (count, None, Some(Issue::InvalidTime));
        };
        if observed >= 0 && end > observed.saturating_add(MAX_CLOCK_LEAD_NANOSECONDS) {
            return (count, None, Some(Issue::FutureTime));
        }
        if !Self::valid_clock_ratio(count, width) {
            return (count, None, Some(Issue::ClockRatio));
        }
        let mixed = self
            .origin
            .filter(|_| self.capture_frame > 0)
            .map_or(0, |origin| {
                let end = i128::from(origin)
                    + i128::from(self.capture_frame) * i128::from(FRAME_NANOSECONDS);
                i64::try_from(end).unwrap_or(i64::MAX)
            });
        let lane_end = self.lanes[lane as usize].last_end.unwrap_or(0);
        let boundary = mixed.max(lane_end);
        let skipped = ((boundary.saturating_sub(start).max(0) as u128) * count as u128)
            .div_ceil(width as u128)
            .min(count as u128) as usize;
        let kept = (skipped < count)
            .then(|| start + (width as u128 * skipped as u128 / count as u128) as i64);
        let issue = (skipped != 0).then_some(if mixed >= lane_end {
            Issue::MixedFrontier
        } else {
            Issue::LaneOverlap
        });
        (skipped, kept, issue)
    }

    /// 無音と確かめた位置の直後に PC 音声が再開するとき、受け付ける前に無音を `start` まで
    /// 延ばして `true` を返す。両 OS の録音ヘルパーは、同じ取得が接続し続けていて受け付け
    /// なかった音声がないと確かめた場合だけ呼ぶ。ミキサーがこの PCM を丸ごと除く場合は、
    /// 除いたときの位置の進み方が変わって WAV が変わりうるため延ばさない。
    pub fn extend_quiet(
        &mut self,
        sequence: u64,
        samples: usize,
        start: i64,
        end: i64,
        observed: i64,
    ) -> Result<bool, &'static str> {
        if samples == 0
            || samples > MAX_BLOCK
            || observed < 0
            || start <= self.lanes[1].through
            || self.admission(1, samples, start, end, observed).1.is_none()
        {
            return Ok(false);
        }
        self.advance_with_quiet(1, sequence, start, true)?;
        Ok(true)
    }

    fn push_inner(
        &mut self,
        lane: u32,
        epoch: u64,
        sequence: u64,
        samples: &[i16],
        start: i64,
        end: i64,
    ) -> Result<(), &'static str> {
        if self.failed
            || self.finished
            || lane > 1
            || samples.is_empty()
            || samples.len() > MAX_BLOCK
            || start < 0
            || end <= start
        {
            return Err("invalid live WAV PCM");
        }
        let origin = self.origin.unwrap_or(start);
        if self.capture_frame > 0
            && i128::from(start) * i128::from(RATE)
                < i128::from(origin) * i128::from(RATE)
                    + i128::from(self.capture_frame) * 1_000_000_000
        {
            return Err("live WAV PCM predates mixed frontier");
        }
        if !Self::valid_clock_ratio(samples.len(), end - start) {
            return Err("live WAV PCM capacity exceeded");
        }
        let source = &self.lanes[lane as usize];
        if sequence
            != source
                .sequence
                .checked_add(1)
                .ok_or("live WAV sequence overflow")?
            || epoch < source.epoch
            || source.last_end.is_some_and(|previous| start < previous)
        {
            return Err("live WAV input order mismatch");
        }
        self.admit_pcm(lane, epoch, sequence, samples, start, end)
    }

    fn valid_clock_ratio(count: usize, width: i64) -> bool {
        let width = width as u128 * u128::from(RATE);
        let signal = count as u128 * 1_000_000_000;
        signal <= width * 64 && width <= signal * 64
    }

    fn admit_pcm(
        &mut self,
        lane: u32,
        epoch: u64,
        sequence: u64,
        samples: &[i16],
        start: i64,
        end: i64,
    ) -> Result<(), &'static str> {
        if !self.permits_pcm(samples.len()) {
            return Err("live WAV PCM capacity exceeded");
        }
        let source = &mut self.lanes[lane as usize];
        let received = source
            .received
            .checked_add(samples.len() as u64)
            .ok_or("live WAV length overflow")?;
        source.spans.push_back(Span {
            first: source.received,
            start,
            end,
            samples: samples.to_vec(),
        });
        source.received = received;
        source.sequence = sequence;
        source.epoch = epoch;
        source.last_end = Some(end);
        source.through = source.through.max(end);
        self.origin = Some(if self.capture_frame == 0 {
            self.origin.map_or(start, |origin| origin.min(start))
        } else {
            self.origin.unwrap_or(start)
        });
        self.buffered_samples += samples.len();
        self.buffered_spans += 1;
        self.record_waveform(lane as usize, samples, start, end);
        Ok(())
    }

    fn permits_pcm(&self, samples: usize) -> bool {
        self.buffered_samples
            .checked_add(samples)
            .is_some_and(|n| n <= limits::MAX_STORAGE_PENDING_BYTES as usize / 2)
            && self.buffered_spans < limits::MAX_STORAGE_PENDING_JOBS as usize
    }

    /// A barrier is sequenced after all PCM it covers, including converter
    /// tails. It is an observation of admitted data, not an OS timing promise.
    pub fn advance(&mut self, lane: u32, sequence: u64, through: i64) -> Result<(), &'static str> {
        self.advance_with_quiet(lane, sequence, through, false)
    }

    /// `quiet` なら、進めた範囲を再生のない区間として波形に残す。PC 音声の取得が接続中で、
    /// 待っている音声がないことを録音側が確かめた場合だけ指定する。マイクには指定できない。
    pub fn advance_with_quiet(
        &mut self,
        lane: u32,
        sequence: u64,
        through: i64,
        quiet: bool,
    ) -> Result<(), &'static str> {
        if self.failed || self.finished || lane > 1 || through < 0 || (quiet && lane != 1) {
            self.failed = true;
            return Err("invalid live WAV barrier");
        }
        let source = &mut self.lanes[lane as usize];
        if sequence != source.sequence || through < source.through {
            self.failed = true;
            return Err("live WAV barrier overtook PCM");
        }
        let previous = source.through;
        source.through = through;
        if quiet && through > previous {
            match self.quiet.back_mut() {
                Some(last) if last.1 == previous => last.1 = through,
                _ => self.quiet.push_back((previous, through)),
            }
            self.quiet_through = Some(through);
        }
        self.settle_waveform();
        Ok(())
    }

    /// 確定済みの波形区間の写し。音声を受け付けて波形の時刻原点が決まるまでは区間を
    /// 持たない。保存先の空きや書き込みの進み具合には左右されない。
    pub fn waveform(&self) -> WaveformSnapshot {
        self.waveform
            .snapshot(self.waveform_origin, self.quiet_through)
    }

    pub fn drain(
        &mut self,
        through: i64,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.drain_bounded(through, u64::MAX, write, &mut |_| Ok(()))
    }

    pub fn drain_recording(
        &mut self,
        through: i64,
        elapsed_ns: u64,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.drain_bounded(through, Self::recording_budget(elapsed_ns), write, omit)
    }

    fn drain_bounded(
        &mut self,
        through: i64,
        budget: u64,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.failed || self.finished || through < 0 {
            return Err("invalid live WAV drain");
        }
        let Some(origin) = self.origin else {
            return Ok(());
        };
        let safe = through
            .min(self.lanes[0].through)
            .min(self.lanes[1].through);
        let limit = safe.saturating_sub(origin).max(0) as u64 / FRAME_NANOSECONDS as u64;
        let result = self.emit_to(
            limit,
            budget,
            false,
            &mut || Ok(MAX_BLOCK),
            write,
            omit,
            None,
        );
        self.failed |= result.is_err();
        result
    }

    /// 空きが生まれるまで保存先の上限で排出を保留する。入力の上限が近い場合だけ、
    /// 古いスパンを解放できる位置まで進め、遅れている入力には通常の遅着判定を適用する。
    pub fn drain_recording_available(
        &mut self,
        through: i64,
        elapsed_ns: u64,
        incoming: Option<PendingRecordingInput>,
        writable: &mut impl FnMut() -> Result<usize, &'static str>,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
        report_pressure: &mut dyn FnMut(u32, i64, i64, u64),
    ) -> Result<(), &'static str> {
        if self.failed || self.finished || through < 0 {
            return Err("invalid live WAV drain");
        }
        let Some(origin) = self.origin else {
            return Ok(());
        };
        loop {
            let safe = if let Some(input) = incoming.as_ref() {
                let Some(lane) = self.lanes.get(input.lane as usize) else {
                    return Ok(());
                };
                let mixed = origin
                    .saturating_add((self.capture_frame as i64).saturating_mul(FRAME_NANOSECONDS));
                // 検査で除かれる入力のために、相手の音声を待つ区間を先に確定しない。
                if self.permits_pcm(input.samples)
                    || input.samples > MAX_BLOCK
                    || input.start < 0
                    || input.end <= input.start.max(mixed).max(lane.last_end.unwrap_or(0))
                    || input.end > through.saturating_add(MAX_CLOCK_LEAD_NANOSECONDS)
                    || !Self::valid_clock_ratio(input.samples, input.end - input.start)
                {
                    return Ok(());
                }
                // 片側が再開すると、その入力に残していた最後の古いスパンを解放できる。
                self.advance_capture(self.capture_frame, origin);
                if self.permits_pcm(input.samples) {
                    return Ok(());
                }
                let Some(end) = self
                    .lanes
                    .iter()
                    .filter(|&lane| lane.spans.len() > 1)
                    .map(|lane| lane.spans[0].end)
                    .min()
                else {
                    return Ok(());
                };
                end.saturating_add((MAX_HALO as i64 + 1) * FRAME_NANOSECONDS)
            } else {
                self.lanes[0].through.min(self.lanes[1].through)
            };
            let limit =
                safe.min(through).saturating_sub(origin).max(0) as u64 / FRAME_NANOSECONDS as u64;
            let before = self.capture_frame;
            let result = self.emit_to(
                limit,
                Self::recording_budget(elapsed_ns),
                false,
                writable,
                write,
                omit,
                incoming.is_some().then_some(&mut *report_pressure),
            );
            self.failed |= result.is_err();
            result?;
            if incoming.is_none() || self.capture_frame == before {
                return Ok(());
            }
        }
    }

    pub fn finish(
        &mut self,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.finish_bounded(u64::MAX, write, &mut |_| Ok(()))
    }

    pub fn finish_recording(
        &mut self,
        elapsed_ns: u64,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.finish_bounded(Self::recording_budget(elapsed_ns), write, omit)
    }

    fn recording_budget(elapsed_ns: u64) -> u64 {
        elapsed_ns / FRAME_NANOSECONDS as u64 + RECORDING_GRACE_FRAMES
    }

    fn finish_bounded(
        &mut self,
        budget: u64,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.failed {
            return Err("live WAV mixer failed");
        }
        if self.finished {
            return Ok(());
        }
        if let Some(origin) = self.origin {
            let end = self
                .lanes
                .iter()
                .filter_map(|lane| lane.last_end)
                .max()
                .unwrap_or(origin);
            let safe = self.lanes[0].through.min(self.lanes[1].through).max(end);
            let limit =
                (safe.saturating_sub(origin).max(0) as u64).div_ceil(FRAME_NANOSECONDS as u64);
            if let Err(error) = self.emit_to(
                limit,
                budget,
                true,
                &mut || Ok(MAX_BLOCK),
                write,
                omit,
                None,
            ) {
                self.failed = true;
                return Err(error);
            }
        }
        self.finished = true;
        Ok(())
    }

    fn emit_to(
        &mut self,
        limit: u64,
        budget: u64,
        finalizing: bool,
        writable: &mut impl FnMut() -> Result<usize, &'static str>,
        write: &mut impl FnMut(&[i16], u64, i64, u32) -> Result<(), &'static str>,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
        mut pressure: Option<&mut dyn FnMut(u32, i64, i64, u64)>,
    ) -> Result<(), &'static str> {
        static SILENCE: [i16; MAX_BLOCK] = [0; MAX_BLOCK];
        let origin = self.origin.ok_or("live WAV origin missing")?;
        if limit > limits::SAFE_INTEGER {
            return Err("live WAV output overflow");
        }
        while self.capture_frame < limit {
            let start = self.capture_frame;
            let available = budget.saturating_sub(self.emitted);
            let Some((value, mask)) =
                self.mix_frame(origin, start, finalizing || pressure.is_some())?
            else {
                break;
            };
            let space = writable()?.min(MAX_BLOCK);
            if space == 0 {
                break;
            }
            if mask == 0 {
                let next = self
                    .lanes
                    .iter()
                    .flat_map(|lane| &lane.spans)
                    .filter_map(|span| {
                        let relative = u64::try_from(span.start.checked_sub(origin)?).ok()?;
                        let frame = relative.div_ceil(FRAME_NANOSECONDS as u64);
                        (frame > start).then_some(frame)
                    })
                    .min()
                    .map_or(limit, |frame| frame.min(limit));
                // 確定できる残り区間が経過時間の予算に収まるよう、空白の先頭から余分な分を飛ばす。
                let excess = (limit - start).saturating_sub(available);
                let skipped = (next - start).min(excess);
                if skipped > 0 {
                    self.omit_to(origin, start + skipped, omit)?;
                    continue;
                }
                let count = (next - start).min(space as u64) as usize;
                write(&SILENCE[..count], self.emitted, origin, 0)?;
                self.emitted += count as u64;
                self.advance_capture(start + count as u64, origin);
            } else {
                if available == 0 {
                    // 次回の観測で予算が増えるまでは、受理済みの入力を手元に残す。
                    if finalizing {
                        self.omit_to(origin, limit, omit)?;
                    }
                    break;
                }
                let count = (limit - start).min(available).min(space as u64) as usize;
                let mut pcm = Vec::with_capacity(count);
                pcm.push(value);
                while pcm.len() < count {
                    let Some((sample, coverage)) = self.mix_frame(
                        origin,
                        start + pcm.len() as u64,
                        finalizing || pressure.is_some(),
                    )?
                    else {
                        break;
                    };
                    if coverage != mask {
                        break;
                    }
                    pcm.push(sample);
                }
                write(&pcm, self.emitted, origin, mask)?;
                if let Some(report) = pressure.as_deref_mut() {
                    let from =
                        origin.saturating_add((start as i64).saturating_mul(FRAME_NANOSECONDS));
                    let end = from.saturating_add(pcm.len() as i64 * FRAME_NANOSECONDS);
                    if mask == 1 || mask == 2 {
                        report(u32::from(mask == 1), from, end, pcm.len() as u64);
                    }
                }
                self.emitted += pcm.len() as u64;
                self.advance_capture(start + pcm.len() as u64, origin);
            }
        }
        Ok(())
    }

    /// 合成したサンプルと coverage を返す。
    fn mix_frame(
        &mut self,
        origin: i64,
        frame: u64,
        finalizing: bool,
    ) -> Result<Option<(i16, u32)>, &'static str> {
        let time = origin as u128 * u128::from(RATE) + u128::from(frame) * 1_000_000_000;
        let left = self.lanes[0].sample(time, finalizing)?;
        let right = self.lanes[1].sample(time, finalizing)?;
        let (sample, mask) = match (left, right) {
            (Sample::Pending, _) | (_, Sample::Pending) => return Ok(None),
            (Sample::Value(left), Sample::Value(right)) => ((left + right) / 2.0, 3),
            (Sample::Value(value), Sample::Missing) => (value, 1),
            (Sample::Missing, Sample::Value(value)) => (value, 2),
            (Sample::Missing, Sample::Missing) => (0.0, 0),
        };
        let sample = sample
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        Ok(Some((sample, mask)))
    }

    /// 受け付けた音声を波形集計に加える。保存先へ渡す前に呼ぶので、保存が遅れても
    /// 波形は遅れない。サンプル `i` の時刻は `start + (end - start) * i / 個数`。
    /// 波形の原点より前と、確定済みの区間にかかる分は加えない。
    fn record_waveform(&mut self, lane: usize, samples: &[i16], start: i64, end: i64) {
        let origin = *self.waveform_origin.get_or_insert(start);
        let bin_ns = i128::from(FRAME_NANOSECONDS) * i128::from(WAVEFORM_BIN_FRAMES);
        let settled = i128::from(origin) + i128::from(self.waveform.open()) * bin_ns;
        let (start, width, count) = (
            i128::from(start),
            i128::from(end) - i128::from(start),
            samples.len() as i128,
        );
        // 時刻 `time` 以降の最初のサンプル番号。
        let index_at = |time: i128| ((time - start).max(0) * count + width - 1) / width;
        let mut index = index_at(settled);
        while index < count {
            let time = start + width * index / count;
            let bin = (time - i128::from(origin)) / bin_ns;
            let next = index_at(i128::from(origin) + (bin + 1) * bin_ns).clamp(index + 1, count);
            let peak = samples[index as usize..next as usize]
                .iter()
                .map(|value| i32::from(*value).unsigned_abs())
                .max()
                .unwrap_or(0);
            self.waveform.record(lane, bin as u64, f64::from(peak));
            index = next;
        }
    }

    /// 両方の入力が受け付けた時刻（`through`）を過ぎた区間を確定する。保存先の空きや
    /// 経過時間の予算は見ない。
    fn settle_waveform(&mut self) {
        let Some(origin) = self.waveform_origin else {
            return;
        };
        let safe = self.lanes[0].through.min(self.lanes[1].through);
        let frames = safe.saturating_sub(origin).max(0) as u64 / FRAME_NANOSECONDS as u64;
        let quiet = &self.quiet;
        self.waveform
            .settle_to(frames / WAVEFORM_BIN_FRAMES, |bin| {
                Self::quiet_in_bin(quiet, origin, bin)
            });
        let open = i128::from(origin)
            + i128::from(self.waveform.open())
                * i128::from(FRAME_NANOSECONDS)
                * i128::from(WAVEFORM_BIN_FRAMES);
        while self
            .quiet
            .front()
            .is_some_and(|range| i128::from(range.1) <= open)
        {
            self.quiet.pop_front();
        }
    }

    /// 区間 `bin` のフレームのうち、無音として進めた範囲に入るものがあるか。
    fn quiet_in_bin(quiet: &VecDeque<(i64, i64)>, origin: i64, bin: u64) -> bool {
        let first = bin * WAVEFORM_BIN_FRAMES;
        let last = first + WAVEFORM_BIN_FRAMES - 1;
        let frame_ns = i128::from(FRAME_NANOSECONDS);
        for &(from, to) in quiet {
            let begin = (i128::from(from) - i128::from(origin)).max(0);
            let frame = (((begin + frame_ns - 1) / frame_ns) as u64).max(first);
            if frame > last {
                break;
            }
            if i128::from(origin) + i128::from(frame) * frame_ns < i128::from(to) {
                return true;
            }
        }
        false
    }

    fn omit_to(
        &mut self,
        origin: i64,
        end: u64,
        omit: &mut impl FnMut(WavOmission) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let time = |frame| {
            i64::try_from(i128::from(origin) + i128::from(frame) * i128::from(FRAME_NANOSECONDS))
                .map_err(|_| "live WAV capture time overflow")
        };
        omit(WavOmission {
            frame: self.emitted,
            start_nanoseconds: time(self.capture_frame)?,
            end_nanoseconds: time(end)?,
        })?;
        self.advance_capture(end, origin);
        Ok(())
    }

    fn advance_capture(&mut self, frame: u64, origin: i64) {
        self.capture_frame = frame;
        let next_time = origin as u128 * u128::from(RATE) + u128::from(frame) * 1_000_000_000;
        for lane in &mut self.lanes {
            while lane.spans.len() > 1 {
                let first = &lane.spans[0];
                // コンバーターが境界をまたいで参照する左側のサンプルを保持する。
                if first.end as u128 * u128::from(RATE) + MAX_HALO as u128 * 1_000_000_000
                    > next_time
                {
                    break;
                }
                let removed = lane.spans.pop_front().unwrap();
                self.buffered_samples -= removed.samples.len();
                self.buffered_spans -= 1;
            }
        }
    }
}

enum Sample {
    Missing,
    Pending,
    Value(f64),
}

impl Lane {
    fn sample(&mut self, time: u128, finalizing: bool) -> Result<Sample, &'static str> {
        let scale = u128::from(RATE);
        let Some(index) = self
            .spans
            .iter()
            .position(|span| span.start as u128 * scale <= time && time < span.end as u128 * scale)
        else {
            return Ok(Sample::Missing);
        };
        let span = &self.spans[index];
        let count = span.samples.len();
        let width = span.end - span.start;
        let denominator = width as u128 * scale;
        let position = (time - span.start as u128 * scale) * count as u128;
        let base = (position / denominator) as usize;
        if count as u128 * 1_000_000_000 == denominator && position.is_multiple_of(denominator) {
            return Ok(Sample::Value(f64::from(span.samples[base])));
        }
        let key = (count, width);
        match self.filters.iter().position(|(old, _)| *old == key) {
            Some(0) => {}
            Some(found) => self.filters[..=found].rotate_right(1),
            None => {
                let filter = Filter::for_step(count as u128 * 1_000_000_000, denominator)
                    .map_err(|_| "live WAV clock ratio unsupported")?;
                if self.filters.len() >= FILTER_CACHE {
                    self.filters.pop();
                }
                self.filters.insert(0, (key, filter));
            }
        }
        let filter = &self.filters[0].1;
        let half = usize::try_from(filter.half).map_err(|_| "live WAV filter overflow")?;
        if half > MAX_HALO {
            return Err("live WAV filter capacity exceeded");
        }
        let raw = span.first + base as u64;
        // フィルターが読む範囲 `[from, to)` を覆うところまでだけ、連続するスパンをたどる。
        // 待ちが積んで連続するスパンが数千に及んでも、1フレームの処理量を一定に保つ。
        let wanted_from = raw.saturating_sub(half as u64);
        let wanted_to = raw + half as u64 + 2;
        let mut run_first = index;
        while run_first > 0
            && self.spans[run_first].first > wanted_from
            && self.spans[run_first - 1].end == self.spans[run_first].start
        {
            run_first -= 1;
        }
        let mut run_last = index;
        while run_last + 1 < self.spans.len()
            && self.spans[run_last].first + (self.spans[run_last].samples.len() as u64) < wanted_to
            && self.spans[run_last].end == self.spans[run_last + 1].start
        {
            run_last += 1;
        }
        let first = self.spans[run_first].first;
        let last_span = &self.spans[run_last];
        let last = last_span.first + last_span.samples.len() as u64;
        if !finalizing
            && raw + half as u64 >= last
            && run_last + 1 == self.spans.len()
            && self.through <= last_span.end
        {
            return Ok(Sample::Pending);
        }
        let from = raw.saturating_sub(half as u64).max(first);
        let to = (raw + half as u64 + 2).min(last);
        let mut input = [0_f32; MAX_HALO * 2 + 3];
        let mut at = 0;
        for source in self
            .spans
            .iter()
            .skip(run_first)
            .take(run_last - run_first + 1)
        {
            let start = from
                .saturating_sub(source.first)
                .min(source.samples.len() as u64) as usize;
            let end = to
                .saturating_sub(source.first)
                .min(source.samples.len() as u64) as usize;
            for value in &source.samples[start..end] {
                input[at] = f32::from(*value) / 32768.0;
                at += 1;
            }
        }
        if at == 0 {
            return Err("live WAV filter samples missing");
        }
        let numerator = position + u128::from(span.first) * denominator;
        Ok(Sample::Value(
            f64::from(filter.sample_at(&input[..at], numerator, denominator, from)) * 32768.0,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::waveform::{WAVEFORM_BINS, WAVEFORM_BIN_FRAMES, WAVEFORM_GAP};
    const OWNER: &str = "8fded017-0c11-4caf-aab3-ce668fd67275";

    /// 保存や相手の入力を待って連続するスパンが積んでも、混合の結果は、1つずつ混合した場合と
    /// 同じになる（フィルターの読む範囲だけをたどっても、サンプルは変わらない）。
    #[test]
    fn backlogged_spans_mix_exactly_like_incremental_ones() {
        const SPANS: i64 = 1500;
        // 時計が公称とずれる幅（10.0001 ms）で、フィルターの経路を通す。途中に隙間を入れる。
        const WIDTH: i64 = 10_000_100;
        let run = |incremental: bool| {
            let mut mixer = LiveMixer::new();
            let mut written: Vec<(Vec<i16>, u32)> = Vec::new();
            let mut sequence = [0u64; 2];
            let start = 1_000_000_000i64;
            let mut drain = |mixer: &mut LiveMixer, through: i64| {
                mixer
                    .drain_recording_available(
                        through,
                        u64::MAX / 4,
                        None,
                        &mut || Ok(MAX_BLOCK),
                        &mut |pcm, _, _, mask| {
                            written.push((pcm.to_vec(), mask));
                            Ok(())
                        },
                        &mut |_| Ok(()),
                        &mut |_, _, _, _| {},
                    )
                    .unwrap();
            };
            for index in 0..SPANS {
                for lane in 0..2u32 {
                    // マイクは 40 スパンごとに 3 スパン欠ける。
                    if lane == 0 && index % 40 >= 37 {
                        continue;
                    }
                    let samples: Vec<i16> = (0..160)
                        .map(|n| {
                            ((index * 160 + n) * (7 + i64::from(lane)) % 20_000) as i16 - 10_000
                        })
                        .collect();
                    sequence[lane as usize] += 1;
                    let from = start + index * WIDTH;
                    mixer
                        .push(
                            lane,
                            1,
                            sequence[lane as usize],
                            &samples,
                            from,
                            from + WIDTH,
                        )
                        .unwrap();
                }
                if incremental {
                    drain(&mut mixer, start + (index + 1) * WIDTH);
                }
            }
            let end = start + SPANS * WIDTH;
            mixer.advance(0, sequence[0], end).unwrap();
            mixer.advance(1, sequence[1], end).unwrap();
            drain(&mut mixer, end);
            let flat: Vec<(i16, u32)> = written
                .iter()
                .flat_map(|(pcm, mask)| pcm.iter().map(move |value| (*value, *mask)))
                .collect();
            flat
        };
        let incremental = run(true);
        let backlog = run(false);
        assert!(incremental.len() > 200_000);
        assert_eq!(incremental, backlog);
    }

    #[test]
    fn fixed_header_switches_to_rf64_without_moving_pcm() {
        let small = header(160).unwrap();
        assert_eq!(&small[..4], b"RIFF");
        assert_eq!(&small[12..16], b"JUNK");
        assert_eq!(&small[72..76], b"data");
        assert_eq!(u32::from_le_bytes(small[76..80].try_into().unwrap()), 320);
        let large = header(u64::from(u32::MAX)).unwrap();
        assert_eq!(&large[..4], b"RF64");
        assert_eq!(&large[12..16], b"ds64");
        assert_eq!(
            u64::from_le_bytes(large[36..44].try_into().unwrap()),
            u64::from(u32::MAX)
        );
        assert!(header(u64::MAX).is_err());
    }

    fn receipt(prefix: &WavPrefix, count: u64) -> Vec<u8> {
        serde_json::to_vec(&WavReceipt {
            schema_version: 1,
            owner_id: OWNER.into(),
            sequence: prefix.checkpoints + 1,
            frame_start: prefix.frames,
            frames: count,
            capture_origin_nanoseconds: 1_000_000,
            pcm_sha256: "ab".repeat(32),
            previous_entry_sha256: prefix.hash(),
            missing_ranges: vec![],
            coverage_frames: [0, 0],
            omitted_capture: None,
        })
        .unwrap()
    }

    #[test]
    fn recording_budget_skips_the_four_day_gap_without_losing_the_next_input() {
        const MIC: i64 = 77_478_006_215_000;
        const HOST: i64 = 446_413_058_500_100;
        const ELAPSED: u64 = 10_000_000_000;
        const PACKET_NS: i64 = 10_000_000;
        let through = MIC + (HOST + ELAPSED as i64 - MIC) / FRAME_NANOSECONDS * FRAME_NANOSECONDS;
        let budget = 15 * u64::from(RATE);
        let mut mixer = LiveMixer::new();
        mixer
            .push(0, 1, 1, &[1000; 160], MIC, MIC + PACKET_NS)
            .unwrap();
        mixer
            .push(1, 1, 1, &[2000; 160], HOST, HOST + PACKET_NS)
            .unwrap();
        mixer.advance(0, 1, through).unwrap();
        mixer.advance(1, 1, through).unwrap();
        let mut total = 0;
        let mut covered = [0; 2];
        let mut omissions = Vec::new();
        let mut write = |pcm: &[i16], first, _, mask| {
            assert_eq!(first, total);
            total += pcm.len() as u64;
            assert!(total <= budget);
            for (lane, count) in covered.iter_mut().enumerate() {
                if mask == 1 << lane {
                    *count += pcm.len();
                }
            }
            Ok(())
        };
        let mut omit = |gap| {
            omissions.push(gap);
            Ok(())
        };
        mixer
            .drain_recording(through, ELAPSED, &mut write, &mut omit)
            .unwrap();
        mixer
            .finish_recording(ELAPSED, &mut write, &mut omit)
            .unwrap();
        assert_eq!(total, budget);
        assert_eq!(covered[0], 160);
        assert!(covered[1] >= 159);
        assert_eq!(omissions.len(), 1);
        let gap = omissions[0];
        assert_eq!(gap.frame, 160);
        assert_eq!(gap.start_nanoseconds, MIC + PACKET_NS);
        assert!(gap.end_nanoseconds > HOST - 5_000_000_000 && gap.end_nanoseconds <= HOST);
    }

    #[test]
    fn a_real_two_minute_gap_is_kept_and_written_in_blocks() {
        let mut mixer = LiveMixer::new();
        let origin = 1_000_000_000;
        let packet = 10_000_000;
        let gap = 120_000_000_000;
        let resumed = origin + packet + gap;
        let through = resumed + packet;
        mixer
            .push(0, 1, 1, &[1000; 160], origin, origin + packet)
            .unwrap();
        mixer.push(0, 1, 2, &[2000; 160], resumed, through).unwrap();
        mixer.advance(1, 0, through).unwrap();
        let mut silence = 0;
        let mut blocks = 0;
        mixer
            .drain_recording(
                through,
                (through - origin) as u64,
                &mut |pcm, _, _, coverage| {
                    if coverage == 0 {
                        assert!(pcm.iter().all(|value| *value == 0));
                        silence += pcm.len();
                        blocks += 1;
                    }
                    Ok(())
                },
                &mut |_| panic!("実経過に収まる空白が省略されました"),
            )
            .unwrap();
        assert_eq!(silence, 120 * RATE as usize);
        assert_eq!(blocks, silence.div_ceil(MAX_BLOCK));
    }

    #[test]
    fn omission_after_a_full_checkpoint_has_its_own_hashed_receipt() {
        let initial = WavPrefix::default();
        let prefix = initial.prepare(&receipt(&initial, 64_000)).unwrap().next;
        let mut entry: WavReceipt = serde_json::from_slice(&receipt(&prefix, 0)).unwrap();
        let frame = prefix.frames;
        entry.pcm_sha256 = hex(&Sha256::digest([]));
        entry.omitted_capture = Some(WavOmission {
            frame,
            start_nanoseconds: 4_001_000_000,
            end_nanoseconds: 446_413_058_500_100,
        });
        let next = prefix
            .prepare(&serde_json::to_vec(&entry).unwrap())
            .unwrap()
            .next;
        assert_eq!(next.frames, frame);
        assert_eq!(next.checkpoints, prefix.checkpoints + 1);
        assert!(next.has_omissions);
        assert_ne!(next.hash(), prefix.hash());
        entry.omitted_capture.as_mut().unwrap().frame -= 1;
        assert!(prefix
            .prepare(&serde_json::to_vec(&entry).unwrap())
            .is_err());
    }

    #[test]
    fn checkpoint_preparation_is_atomic_and_binds_order_owner_and_bytes() {
        let empty = WavPrefix::default();
        let bytes = receipt(&empty, 64000);
        let prepared = empty.prepare(&bytes).unwrap();
        assert_eq!(empty, WavPrefix::default());
        assert_eq!(prepared.next.frames, 64000);
        assert_eq!(prepared.next.hash(), Some(hex(&Sha256::digest(&bytes))));
        assert!(prepared.next.prepare(&bytes).is_err());
        let tip: WavTip = serde_json::from_slice(&prepared.next.tip(OWNER, true).unwrap()).unwrap();
        assert!(tip.producer_closed);
        let mut second: WavReceipt = serde_json::from_slice(&receipt(&prepared.next, 10)).unwrap();
        second.owner_id = "a7098979-5715-4b38-a4ec-85709da792ea".into();
        assert!(prepared
            .next
            .prepare(&serde_json::to_vec(&second).unwrap())
            .is_err());
        second.owner_id = OWNER.into();
        second.previous_entry_sha256 = Some("cd".repeat(32));
        assert!(prepared
            .next
            .prepare(&serde_json::to_vec(&second).unwrap())
            .is_err());
    }

    #[test]
    fn four_second_checkpoint_chain_crosses_riff_and_keeps_both_evidence_limits() {
        const BLOCK_FRAMES: u64 = 64_000;
        let pcm_hash = hex(&Sha256::digest(vec![0; BLOCK_FRAMES as usize * 2]));
        let encode = |prefix: &WavPrefix, previous: Option<String>| {
            serde_json::to_vec(&WavReceipt {
                schema_version: 1,
                owner_id: OWNER.into(),
                sequence: prefix.checkpoints + 1,
                frame_start: prefix.frames,
                frames: BLOCK_FRAMES,
                capture_origin_nanoseconds: 8_000_000_000_000_000_000,
                pcm_sha256: pcm_hash.clone(),
                previous_entry_sha256: previous,
                missing_ranges: vec![],
                coverage_frames: [BLOCK_FRAMES; 2],
                omitted_capture: None,
            })
            .unwrap()
        };
        let mut prefix = WavPrefix::default();
        let mut expected_chain = None;
        let mut before_last = None;
        for sequence in 1..=MAX_CHECKPOINTS {
            let bytes = encode(&prefix, expected_chain.clone());
            let next_hash = hex(&Sha256::digest(&bytes));
            let prepared = prefix.prepare(&bytes).unwrap();
            prefix = prepared.next;
            expected_chain = Some(next_hash);
            assert_eq!(prefix.checkpoints, sequence);
            assert_eq!(prefix.frames, u64::from(sequence) * BLOCK_FRAMES);
            assert_eq!(prefix.hash(), expected_chain);
            if sequence == 33_554 {
                assert_eq!(&header(prefix.frames).unwrap()[..4], b"RIFF");
            }
            if sequence == 33_555 {
                let header = header(prefix.frames).unwrap();
                assert_eq!(&header[..4], b"RF64");
                assert_eq!(&header[12..16], b"ds64");
                assert_eq!(
                    u64::from_le_bytes(header[20..28].try_into().unwrap()),
                    prefix.frames * 2 + 72
                );
                assert_eq!(
                    u64::from_le_bytes(header[28..36].try_into().unwrap()),
                    prefix.frames * 2
                );
                assert_eq!(
                    u64::from_le_bytes(header[36..44].try_into().unwrap()),
                    prefix.frames
                );
            }
            if sequence == MAX_CHECKPOINTS - 1 {
                before_last = Some(prefix);
            }
        }
        // Even a 19-digit origin and two full-coverage lanes fit comfortably
        // within the existing evidence budget through the WAV count limit.
        assert!(prefix.metadata_bytes <= u64::from(MAX_CHECKPOINTS) * 389);
        assert!(prefix.metadata_bytes + limits::TIP_RESERVE_BYTES <= limits::MAX_METADATA_BYTES);
        let closed: WavTip = serde_json::from_slice(&prefix.tip(OWNER, true).unwrap()).unwrap();
        assert_eq!(closed.checkpoints, MAX_CHECKPOINTS);
        assert_eq!(closed.frames, prefix.frames);
        assert_eq!(closed.last_entry_sha256, expected_chain);
        assert!(closed.producer_closed);
        assert!(prefix.prepare(&encode(&prefix, prefix.hash())).is_err());

        let mut metadata_full = before_last.unwrap();
        metadata_full.metadata_bytes = limits::MAX_METADATA_BYTES - limits::TIP_RESERVE_BYTES;
        assert!(metadata_full
            .prepare(&encode(&metadata_full, metadata_full.hash()))
            .is_err());
        let mut invalid = prefix;
        invalid.checkpoints = MAX_CHECKPOINTS + 1;
        assert!(invalid.tip(OWNER, true).is_err());
        assert_eq!(
            limits::MAX_SEGMENTS,
            32_768,
            "legacy CAF limit is independent"
        );
    }

    #[test]
    fn interval_gain_preserves_single_input_and_counts_received_silence() {
        let mut mixer = LiveMixer::new();
        mixer
            .push(0, 1, 1, &[12000; 8], 1_000_000, 1_500_000)
            .unwrap();
        mixer.push(1, 1, 1, &[0; 4], 1_250_000, 1_500_000).unwrap();
        let mut output = Vec::new();
        mixer
            .finish(&mut |pcm, first, origin, _| {
                assert_eq!(first, output.len() as u64);
                assert_eq!(origin, 1_000_000);
                output.extend_from_slice(pcm);
                Ok(())
            })
            .unwrap();
        assert_eq!(output, [12000, 12000, 12000, 12000, 6000, 6000, 6000, 6000]);
    }

    #[test]
    fn barrier_cannot_overtake_pcm_and_late_pcm_is_never_retimed() {
        let mut mixer = LiveMixer::new();
        mixer
            .push(0, 1, 1, &[9000; 16], 1_000_000, 2_000_000)
            .unwrap();
        assert!(mixer.advance(0, 2, 2_000_000).is_err());
        let mut mixer = LiveMixer::new();
        mixer
            .push(0, 1, 1, &[9000; 16], 1_000_000, 2_000_000)
            .unwrap();
        mixer.advance(1, 0, 2_000_000).unwrap();
        let mut output = Vec::new();
        mixer
            .drain(2_000_000, &mut |pcm, _, _, _| {
                output.extend_from_slice(pcm);
                Ok(())
            })
            .unwrap();
        assert_eq!(output, [9000; 16]);
        assert!(mixer
            .push(1, 1, 1, &[1000; 16], 1_000_000, 2_000_000)
            .is_err());
        assert_eq!(output, [9000; 16]);
    }

    #[test]
    fn recording_discards_invalid_clock_without_advancing_the_origin_or_lanes() {
        let mut mixer = LiveMixer::new();
        let invalid = mixer.push_recording(0, 1, 1, &[200; 16], 1, 0, 0).unwrap();
        assert_eq!(invalid.issue, Some(RecordingInputIssue::InvalidTime));
        assert_eq!(invalid.discarded, 16);
        let future = mixer
            .push_recording(0, 2, 2, &[200; 16], 120_000_000_000, 120_001_000_000, 0)
            .unwrap();
        assert_eq!(future.issue, Some(RecordingInputIssue::FutureTime));
        assert_eq!(future.kept_from, None);
        let ratio = mixer.push_recording(1, 1, 1, &[200; 16], 0, 1, 0).unwrap();
        assert_eq!(ratio.issue, Some(RecordingInputIssue::ClockRatio));
        mixer
            .push_recording(0, 2, 3, &[100; 16], 2_000_000, 3_000_000, 3_000_000)
            .unwrap();
        mixer.advance(1, 1, 3_000_000).unwrap();
        mixer
            .finish(&mut |pcm, first, origin, coverage| {
                assert_eq!((first, origin, coverage), (0, 2_000_000, 1));
                assert_eq!(pcm, &[100; 16]);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn recording_admission_distinguishes_capacity_and_sequence_contract() {
        let mut out_of_order = LiveMixer::new();
        assert!(matches!(
            out_of_order.push_recording(0, 0, 2, &[1], 0, FRAME_NANOSECONDS, 0),
            Err(RecordingInputError::Order)
        ));
        let mut at_capacity = LiveMixer::new();
        for block in 0..limits::MAX_STORAGE_PENDING_JOBS {
            let start = i64::from(block) * FRAME_NANOSECONDS;
            at_capacity
                .push_recording(
                    0,
                    0,
                    u64::from(block) + 1,
                    &[1],
                    start,
                    start + FRAME_NANOSECONDS,
                    start,
                )
                .unwrap();
        }
        let blocks = limits::MAX_STORAGE_PENDING_JOBS;
        let start = i64::from(blocks) * FRAME_NANOSECONDS;
        let dropped = at_capacity
            .push_recording(
                0,
                0,
                u64::from(blocks) + 1,
                &[1],
                start,
                start + FRAME_NANOSECONDS,
                start,
            )
            .unwrap();
        assert_eq!(dropped.issue, Some(RecordingInputIssue::CapacityDropped));
        assert_eq!(dropped.discarded, 1);
        assert_eq!(dropped.through, start + FRAME_NANOSECONDS);

        let mut samples = Vec::new();
        at_capacity
            .drain_recording_available(
                start,
                0,
                Some(PendingRecordingInput {
                    lane: 0,
                    samples: 1,
                    start: start + FRAME_NANOSECONDS,
                    end: start + 2 * FRAME_NANOSECONDS,
                }),
                &mut || Ok(MAX_BLOCK),
                &mut |pcm, _, _, mask| {
                    assert_eq!(mask, 1);
                    samples.extend_from_slice(pcm);
                    Ok(())
                },
                &mut |_| panic!("unexpected omission"),
                &mut |lane, _, _, _| assert_eq!(lane, 1),
            )
            .unwrap();
        assert!(!samples.is_empty());
        let resumed = at_capacity
            .push_recording(
                0,
                0,
                u64::from(blocks) + 2,
                &[2],
                start + FRAME_NANOSECONDS,
                start + 2 * FRAME_NANOSECONDS,
                start,
            )
            .unwrap();
        assert_eq!(resumed.issue, None);
        at_capacity
            .finish_recording(
                0,
                &mut |pcm, _, _, _| {
                    samples.extend_from_slice(pcm);
                    Ok(())
                },
                &mut |_| panic!("unexpected omission"),
            )
            .unwrap();
        assert_eq!(samples.len(), blocks as usize + 2);
        assert_eq!(&samples[blocks as usize - 1..], &[1, 0, 2]);
    }

    #[test]
    fn quiet_reaches_resumed_pc_audio_only_when_the_mixer_keeps_it() {
        const FRAME: i64 = FRAME_NANOSECONDS;
        // マイクの短い区間を保持上限まで積み、PC 音声は時刻 0 まで無音と確かめた状態にする。
        let mut mixer = LiveMixer::new();
        for block in 0..limits::MAX_STORAGE_PENDING_JOBS {
            let start = i64::from(block) * FRAME;
            mixer
                .push_recording(
                    0,
                    0,
                    u64::from(block) + 1,
                    &[1],
                    start,
                    start + FRAME,
                    start,
                )
                .unwrap();
        }
        mixer.advance_with_quiet(1, 0, 0, true).unwrap();
        let end = i64::from(limits::MAX_STORAGE_PENDING_JOBS) * FRAME;
        // 保持上限では、届いた PC 音声を待たずに合成位置が先へ進む。
        mixer
            .drain_recording_available(
                end,
                0,
                Some(PendingRecordingInput {
                    lane: 1,
                    samples: 1,
                    start: FRAME,
                    end: 2 * FRAME,
                }),
                &mut || Ok(MAX_BLOCK),
                &mut |_, _, _, _| Ok(()),
                &mut |_| panic!("unexpected omission"),
                &mut |_, _, _, _| {},
            )
            .unwrap();
        // 合成し終えた位置より丸ごと手前の PCM は、ミキサーが全部捨てる。無音は延ばさない。
        assert!(!mixer.extend_quiet(0, 1, FRAME, 2 * FRAME, end).unwrap());
        // 時刻の検査で除かれる PCM と、観測時刻がない場合も延ばさない。
        let next = end + FRAME;
        for (samples, start, stop, observed) in [
            (1, 0, FRAME, end),
            (1, next, next, end),
            (1, next, next + 1_000_000_000, end),
            (
                1,
                next + 61_000_000_000,
                next + 61_000_000_000 + FRAME,
                next,
            ),
            (1, next, next + FRAME, -1),
            (0, next, next + FRAME, end),
            (MAX_BLOCK + 1, next, next + FRAME, end),
        ] {
            assert!(
                !mixer
                    .extend_quiet(0, samples, start, stop, observed)
                    .unwrap(),
                "{samples} samples at {start}..{stop}, observed {observed}"
            );
        }
        assert_eq!(mixer.quiet_through, None);
        assert!(mixer.extend_quiet(0, 1, next, next + FRAME, next).unwrap());
        assert_eq!(mixer.quiet_through, Some(next));
        // 同じ位置へは二度延ばさない。
        assert!(!mixer.extend_quiet(0, 1, next, next + FRAME, next).unwrap());
        assert!(mixer
            .extend_quiet(1, 1, next + FRAME, next + 2 * FRAME, next)
            .is_err());
    }

    #[test]
    fn sink_failure_is_terminal_and_does_not_advertise_another_block() {
        let mut mixer = LiveMixer::new();
        mixer.push(0, 1, 1, &[1000; 4096], 0, 256_000_000).unwrap();
        assert!(mixer.finish(&mut |_, _, _, _| Err("disk failed")).is_err());
        let mut called = false;
        assert!(mixer
            .finish(&mut |_, _, _, _| {
                called = true;
                Ok(())
            })
            .is_err());
        assert!(!called);
    }

    #[test]
    fn clock_filter_is_independent_of_pcm_packet_boundaries() {
        let input: Vec<i16> = (0..1280)
            .map(|n| ((n * 37) % 30000 - 15000) as i16)
            .collect();
        let run = |chunk: usize| {
            let mut mixer = LiveMixer::new();
            let mut result = Vec::new();
            let mut sequence = 0;
            for first in (0..input.len()).step_by(chunk) {
                sequence += 1;
                let end = (first + chunk).min(input.len());
                let start_ns = 1_000_000_000 + first as i64 * 62_562;
                let end_ns = 1_000_000_000 + end as i64 * 62_562;
                mixer
                    .push(0, 1, sequence, &input[first..end], start_ns, end_ns)
                    .unwrap();
                mixer.advance(1, 0, end_ns).unwrap();
                mixer
                    .drain(end_ns, &mut |pcm, _, _, mask| {
                        assert_eq!(mask, 1);
                        result.extend_from_slice(pcm);
                        Ok(())
                    })
                    .unwrap();
            }
            mixer
                .finish(&mut |pcm, _, _, mask| {
                    assert_eq!(mask, 1);
                    result.extend_from_slice(pcm);
                    Ok(())
                })
                .unwrap();
            result
        };
        assert_eq!(run(1280), run(320));
        assert_eq!(run(1280), run(80));
    }

    #[test]
    fn output_gaps_have_explicit_coverage_without_confusing_zero_pcm() {
        let mut mixer = LiveMixer::new();
        mixer.push(0, 1, 1, &[0; 4], 1_000_000, 1_250_000).unwrap();
        mixer
            .push(0, 1, 2, &[8000; 4], 1_500_000, 1_750_000)
            .unwrap();
        let mut blocks = Vec::new();
        mixer
            .finish(&mut |pcm, first, _, mask| {
                blocks.push((first, pcm.to_vec(), mask));
                Ok(())
            })
            .unwrap();
        assert_eq!(
            blocks,
            vec![
                (0, vec![0; 4], 1),
                (4, vec![0; 4], 0),
                (8, vec![8000; 4], 1)
            ]
        );

        let empty = WavPrefix::default();
        let mut entry: WavReceipt = serde_json::from_slice(&receipt(&empty, 12)).unwrap();
        entry.missing_ranges = vec![[4, 8]];
        assert!(empty.prepare(&serde_json::to_vec(&entry).unwrap()).is_ok());
        entry.missing_ranges = vec![[4, 13]];
        assert!(empty.prepare(&serde_json::to_vec(&entry).unwrap()).is_err());
    }

    #[test]
    fn an_empty_peer_does_not_delay_known_pcm_after_a_sequenced_barrier() {
        let mut mixer = LiveMixer::new();
        mixer
            .push(0, 1, 1, &[16000; 4], 2_000_000, 2_250_000)
            .unwrap();
        let mut output = Vec::new();
        mixer
            .drain(2_250_000, &mut |pcm, _, _, _| {
                output.extend_from_slice(pcm);
                Ok(())
            })
            .unwrap();
        assert!(output.is_empty());
        mixer.advance(1, 0, 2_250_000).unwrap();
        mixer
            .drain(2_250_000, &mut |pcm, _, _, _| {
                output.extend_from_slice(pcm);
                Ok(())
            })
            .unwrap();
        assert_eq!(output, [16000; 4]);
        let mut empty = LiveMixer::new();
        empty.advance(0, 0, 10_000_000_000).unwrap();
        empty.advance(1, 0, 10_000_000_000).unwrap();
        empty
            .finish(&mut |_, _, _, _| panic!("no captured PCM must produce no WAV frames"))
            .unwrap();
    }

    #[test]
    fn finishing_a_backlog_keeps_every_packet_and_cross_packet_filter_halo() {
        let input: Vec<i16> = (0..16384)
            .map(|n| ((n * 29) % 28000 - 14000) as i16)
            .collect();
        for step_ns in [62_500, 62_562] {
            let run = |streaming: bool| {
                let mut mixer = LiveMixer::new();
                let mut output = Vec::new();
                for (index, pcm) in input.chunks(4096).enumerate() {
                    let first = index as i64 * 4096;
                    let start = 1_000_000 + first * step_ns;
                    let end = start + pcm.len() as i64 * step_ns;
                    mixer.push(0, 1, index as u64 + 1, pcm, start, end).unwrap();
                    mixer.advance(1, 0, end).unwrap();
                    if streaming {
                        mixer
                            .drain(end, &mut |samples, _, _, mask| {
                                assert_eq!(mask, 1);
                                output.extend_from_slice(samples);
                                Ok(())
                            })
                            .unwrap();
                    }
                }
                mixer
                    .finish(&mut |samples, _, _, mask| {
                        assert_eq!(mask, 1);
                        output.extend_from_slice(samples);
                        Ok(())
                    })
                    .unwrap();
                output
            };
            assert_eq!(run(false), run(true));
            if step_ns == 62_500 {
                assert_eq!(run(false), input);
            }
        }
    }

    const START: i64 = 1_000_000_000;
    const SECOND: i64 = 1_000_000_000;

    /// 16 kHz ちょうどの 100ms パケットを並べる。変換フィルターを通らないので値が変わらない。
    fn feed(mixer: &mut LiveMixer, lane: u32, sequence: &mut u64, from: i64, to: i64, value: i16) {
        let mut start = from;
        while start < to {
            let end = start + SECOND / 10;
            *sequence += 1;
            let input = mixer
                .push_recording(lane, 1, *sequence, &[value; 1600], start, end, end)
                .unwrap();
            assert_eq!((input.discarded, input.issue), (0, None));
            start = end;
        }
    }

    /// WAV へ渡った内容。連続する同じ coverage・値のフレームは1件にまとめる。
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Written {
        runs: Vec<(u64, u64, u32, i16)>,
        omissions: Vec<(u64, i64, i64)>,
    }

    impl Written {
        fn write(&mut self, pcm: &[i16], first: u64, origin: i64, mask: u32) {
            assert_eq!(origin, START);
            for (offset, value) in pcm.iter().enumerate() {
                let frame = first + offset as u64;
                match self.runs.last_mut() {
                    Some(run) if run.0 + run.1 == frame && run.2 == mask && run.3 == *value => {
                        run.1 += 1
                    }
                    _ => self.runs.push((frame, 1, mask, *value)),
                }
            }
        }
    }

    /// マイクだけ、両方、PC 音声だけ、経過時間の予算による省略を含む代表的な録音。
    fn representative_recording(
        barrier: impl Fn(&mut LiveMixer, u64, i64),
        observe: impl Fn(&LiveMixer),
    ) -> Written {
        let mut mixer = LiveMixer::new();
        let (mut mic, mut pc) = (0, 0);
        feed(&mut mixer, 0, &mut mic, START, START + SECOND, 1000);
        feed(
            &mut mixer,
            1,
            &mut pc,
            START + SECOND / 2,
            START + SECOND * 3 / 2,
            3000,
        );
        feed(
            &mut mixer,
            0,
            &mut mic,
            START + 20 * SECOND,
            START + 21 * SECOND,
            1000,
        );
        barrier(&mut mixer, pc, START + 21 * SECOND);
        let mut output = Written::default();
        let mut omissions = Vec::new();
        for through in [START + SECOND, START + 21 * SECOND] {
            mixer
                .drain_recording(
                    through,
                    2 * SECOND as u64,
                    &mut |pcm, first, origin, mask| {
                        output.write(pcm, first, origin, mask);
                        Ok(())
                    },
                    &mut |gap| {
                        omissions.push((gap.frame, gap.start_nanoseconds, gap.end_nanoseconds));
                        Ok(())
                    },
                )
                .unwrap();
            observe(&mixer);
        }
        mixer
            .finish_recording(
                2 * SECOND as u64,
                &mut |pcm, first, origin, mask| {
                    output.write(pcm, first, origin, mask);
                    Ok(())
                },
                &mut |gap| {
                    omissions.push((gap.frame, gap.start_nanoseconds, gap.end_nanoseconds));
                    Ok(())
                },
            )
            .unwrap();
        output.omissions = omissions;
        output
    }

    fn representative_wav() -> Written {
        Written {
            runs: vec![
                (0, 8000, 1, 1000),
                (8000, 8000, 3, 2000),
                (16000, 8000, 2, 3000),
                (24000, 72000, 0, 0),
                (96000, 16000, 1, 1000),
            ],
            omissions: vec![(24000, START + SECOND * 3 / 2, START + SECOND * 31 / 2)],
        }
    }

    #[test]
    fn waveform_does_not_change_wav_bytes() {
        let plain = representative_recording(
            |mixer, sequence, through| mixer.advance(1, sequence, through).unwrap(),
            |_| {},
        );
        assert_eq!(plain, representative_wav());
        let quiet = representative_recording(
            |mixer, sequence, through| {
                mixer
                    .advance_with_quiet(1, sequence, through, true)
                    .unwrap()
            },
            |mixer| assert!(mixer.waveform().origin_ns.is_some()),
        );
        assert_eq!(quiet, representative_wav());
    }

    fn at(seconds: i64) -> i64 {
        START + seconds * SECOND
    }

    fn drain_discarding(mixer: &mut LiveMixer, through: i64) {
        mixer.drain(through, &mut |_, _, _, _| Ok(())).unwrap();
    }

    fn bins(parts: &[(i16, usize)]) -> Vec<i16> {
        parts
            .iter()
            .flat_map(|(value, count)| std::iter::repeat_n(*value, *count))
            .collect()
    }

    #[test]
    fn waveform_matches_written_coverage() {
        let mut mixer = LiveMixer::new();
        let (mut mic, mut pc) = (0, 0);
        let tenth = SECOND / 10;
        feed(&mut mixer, 0, &mut mic, START, START + 3 * tenth, 16384);
        // 区間内の短い大きな音は、その区間の最大値に出る。
        feed(
            &mut mixer,
            0,
            &mut mic,
            START + 3 * tenth,
            START + 4 * tenth,
            i16::MAX,
        );
        feed(&mut mixer, 0, &mut mic, START + 4 * tenth, at(1), 16384);
        feed(
            &mut mixer,
            1,
            &mut pc,
            START + 5 * tenth,
            START + 15 * tenth,
            8192,
        );
        mixer.advance(0, mic, START + 15 * tenth).unwrap();
        let mut masks = Vec::new();
        mixer
            .drain(START + 15 * tenth, &mut |pcm, first, _, mask| {
                assert_eq!(first, masks.len() as u64);
                masks.resize(masks.len() + pcm.len(), mask);
                Ok(())
            })
            .unwrap();
        let waveform = mixer.waveform();
        assert_eq!(waveform.origin_ns, Some(START));
        assert_eq!(waveform.first_bin, 0);
        // 両方の入力がある区間でも、値は合成前の入力ごとの最大振幅になる。
        assert_eq!(waveform.microphone, [500, 1000, 500, 500, -2, -2]);
        assert_eq!(waveform.system, [-2, -2, 250, 250, 250, 250]);
        assert_eq!(waveform.quiet_through_ns, None);
        assert_eq!(masks.len(), 6 * 4000);
        for (bin, frames) in masks.chunks(4000).enumerate() {
            for (lane, values) in [&waveform.microphone, &waveform.system]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    values[bin] >= 0,
                    frames.iter().any(|mask| mask & (1 << lane) != 0),
                    "bin {bin} lane {lane}"
                );
            }
        }
    }

    #[test]
    fn waveform_quiet_ranges_mark_system_bins() {
        let mut mixer = LiveMixer::new();
        let mut mic = 0;
        feed(&mut mixer, 0, &mut mic, at(0), at(1), 16384);
        mixer.advance_with_quiet(1, 0, at(1), true).unwrap();
        drain_discarding(&mut mixer, at(1));
        assert_eq!(mixer.waveform().quiet_through_ns, Some(at(1)));
        // 無音を確かめずに進めた範囲は空白のままにする。
        feed(&mut mixer, 0, &mut mic, at(1), at(2), 16384);
        mixer.advance(1, 0, at(2)).unwrap();
        drain_discarding(&mut mixer, at(2));
        assert_eq!(mixer.waveform().quiet_through_ns, Some(at(1)));
        // マイクが届かない区間は、PC 音声が無音でもマイクは空白。
        mixer.advance(0, mic, at(3)).unwrap();
        mixer.advance_with_quiet(1, 0, at(3), true).unwrap();
        drain_discarding(&mut mixer, at(3));
        let waveform = mixer.waveform();
        assert_eq!(waveform.microphone, bins(&[(500, 8), (-2, 4)]));
        assert_eq!(waveform.system, bins(&[(-1, 4), (-2, 4), (-1, 4)]));
        assert_eq!(waveform.quiet_through_ns, Some(at(3)));
        // 無音として進めた後に遅れて届いた音声は、WAV に入るので音声の区間になる。
        let mut pc = 0;
        mixer.advance_with_quiet(1, 0, at(4), true).unwrap();
        feed(&mut mixer, 1, &mut pc, at(3), at(3) + SECOND / 10, 8192);
        mixer.advance(0, mic, at(4)).unwrap();
        drain_discarding(&mut mixer, at(4));
        assert_eq!(mixer.waveform().system[12..], [250, -1, -1, -1]);
    }

    #[test]
    fn waveform_quiet_history_stays_bounded_while_recording() {
        let mut mixer = LiveMixer::new();
        let mut mic = 0;
        feed(&mut mixer, 0, &mut mic, at(0), at(1), 16384);
        // マイクを待って確定できない間の、続いた無音は1件にまとめる。
        for step in 1..=300 {
            mixer
                .advance_with_quiet(1, 0, START + step * SECOND / 100, true)
                .unwrap();
            assert!(mixer.quiet.len() <= 1);
        }
        assert_eq!(mixer.quiet.len(), 1);
        // 確定した区間の範囲は捨てる。マイクを待つ間は、PC 音声も1秒分までしか確定しない。
        assert_eq!(mixer.waveform().system, bins(&[(-1, 4)]));
        drain_discarding(&mut mixer, at(1));
        // 合成を終えた無音範囲は残さない。
        for second in 3..100 {
            mixer.advance(0, mic, at(second + 1)).unwrap();
            mixer.advance(1, 0, at(second) + SECOND / 2).unwrap();
            mixer
                .advance_with_quiet(1, 0, at(second + 1), true)
                .unwrap();
            drain_discarding(&mut mixer, at(second + 1));
            assert!(mixer.quiet.len() <= 1);
        }
    }

    #[test]
    fn waveform_quiet_on_microphone_is_rejected() {
        let mut mixer = LiveMixer::new();
        mixer.advance_with_quiet(0, 0, at(0), false).unwrap();
        assert_eq!(
            mixer.advance_with_quiet(0, 0, at(1), true),
            Err("invalid live WAV barrier")
        );
        // 他の不正なバリアと同じく、合成処理は以後使えない。
        assert!(mixer.advance(1, 0, at(1)).is_err());
        assert_eq!(mixer.waveform().quiet_through_ns, None);
    }

    #[test]
    fn waveform_ignores_ranges_the_wav_omits() {
        let mut mixer = LiveMixer::new();
        let mut mic = 0;
        feed(&mut mixer, 0, &mut mic, at(0), at(1), 16384);
        feed(&mut mixer, 0, &mut mic, at(20), at(21), 16384);
        mixer.advance_with_quiet(1, 0, at(21), true).unwrap();
        let mut omissions = Vec::new();
        mixer
            .drain_recording(
                at(21),
                SECOND as u64,
                &mut |_, _, _, _| Ok(()),
                &mut |gap| {
                    omissions.push((gap.start_nanoseconds, gap.end_nanoseconds));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(omissions, [(at(1), at(16))]);
        let waveform = mixer.waveform();
        assert_eq!(waveform.first_bin, 0);
        assert_eq!(waveform.microphone, bins(&[(500, 4), (-2, 76), (500, 4)]));
        // WAV の省略は波形に影響しない。無音として進めた範囲は、省略された範囲も無音のまま。
        assert_eq!(waveform.system, bins(&[(-1, 84)]));
    }

    #[test]
    fn waveform_follows_capture_time_across_the_four_day_omission() {
        const MIC: i64 = 77_478_006_215_000;
        const HOST: i64 = 446_413_058_500_100;
        const ELAPSED: u64 = 10_000_000_000;
        const PACKET_NS: i64 = 10_000_000;
        let through = MIC + (HOST + ELAPSED as i64 - MIC) / FRAME_NANOSECONDS * FRAME_NANOSECONDS;
        let mut mixer = LiveMixer::new();
        mixer
            .push(0, 1, 1, &[1000; 160], MIC, MIC + PACKET_NS)
            .unwrap();
        mixer
            .push(1, 1, 1, &[2000; 160], HOST, HOST + PACKET_NS)
            .unwrap();
        mixer.advance(0, 1, through).unwrap();
        mixer.advance(1, 1, through).unwrap();
        let mut total = 0;
        let mut omissions = Vec::new();
        mixer
            .drain_recording(
                through,
                ELAPSED,
                &mut |pcm, _, _, _| {
                    total += pcm.len() as u64;
                    Ok(())
                },
                &mut |gap| {
                    omissions.push(gap);
                    Ok(())
                },
            )
            .unwrap();
        let gap = omissions[0];
        let capture_end =
            (gap.end_nanoseconds - MIC) as u64 / FRAME_NANOSECONDS as u64 + total - gap.frame;
        let waveform = mixer.waveform();
        assert_eq!(waveform.origin_ns, Some(MIC));
        assert_eq!(waveform.microphone.len(), WAVEFORM_BINS);
        // 区間番号は WAV のフレーム数ではなく、省略を含む捕捉時刻で進む。
        assert_eq!(
            waveform.first_bin + WAVEFORM_BINS as u64,
            capture_end / WAVEFORM_BIN_FRAMES
        );
        assert!(waveform.first_bin > 1_000_000);
        assert!(waveform.microphone.iter().all(|value| *value == -2));
        assert!(waveform.system[..59].iter().all(|value| *value == -2));
    }

    #[test]
    fn waveform_absent_until_audio_is_received() {
        let mut mixer = LiveMixer::new();
        let unavailable = |mixer: &LiveMixer| {
            let waveform = mixer.waveform();
            waveform.origin_ns.is_none()
                && waveform.first_bin == 0
                && waveform.microphone.is_empty()
                && waveform.system.is_empty()
        };
        assert!(unavailable(&mixer));
        // 無音の観測だけでは原点が決まらない。
        mixer.advance_with_quiet(1, 0, at(1), true).unwrap();
        assert!(unavailable(&mixer));
        let mut mic = 0;
        feed(&mut mixer, 0, &mut mic, at(1), at(2), 16384);
        // 原点は最初に受け付けた音声の開始時刻。両方の入力が250msを越えるまで区間はない。
        let waveform = mixer.waveform();
        assert_eq!(waveform.origin_ns, Some(at(1)));
        assert!(waveform.microphone.is_empty() && waveform.system.is_empty());
        mixer.advance(1, 0, at(1) + SECOND / 5).unwrap();
        assert!(mixer.waveform().microphone.is_empty());
        mixer.advance(1, 0, at(1) + SECOND / 4).unwrap();
        let waveform = mixer.waveform();
        assert_eq!(waveform.microphone, [500]);
        assert_eq!(waveform.system, [WAVEFORM_GAP]);
        // 保存先へ何も渡していなくても確定する。
        assert_eq!(mixer.emitted, 0);
    }

    /// 保存先の空きや書き込みの結果は、確定する区間に影響しない。
    #[test]
    fn waveform_settles_without_sink_space_or_writes() {
        let mut mixer = LiveMixer::new();
        let mut mic = 0;
        feed(&mut mixer, 0, &mut mic, at(0), at(1), 16384);
        mixer.advance(1, 0, at(1)).unwrap();
        mixer
            .drain_recording_available(
                at(1),
                SECOND as u64,
                None,
                &mut || Ok(0),
                &mut |_, _, _, _| panic!("no space"),
                &mut |_| panic!("unexpected omission"),
                &mut |_, _, _, _| {},
            )
            .unwrap();
        assert_eq!(mixer.waveform().microphone, [500; 4]);
        assert_eq!(mixer.emitted, 0);
        assert!(mixer
            .drain(at(1), &mut |_, _, _, _| Err("disk failed"))
            .is_err());
        // 書き込みの失敗が確定済みの区間を消さない。
        assert_eq!(mixer.waveform().microphone, [500; 4]);
    }

    /// 保存が止まる間も波形は受け取った音声で伸び続け、保存が戻ると、止まらなかった場合と
    /// 同じ WAV と同じ波形になる。
    #[test]
    fn stalled_storage_does_not_hold_back_the_waveform_or_change_the_wav() {
        const STALL: std::ops::Range<i64> = 5..25;
        let run = |stalled: bool| {
            let mut mixer = LiveMixer::new();
            let (mut mic, mut pc) = (0, 0);
            let mut written = Written::default();
            let mut omissions = Vec::new();
            let mut during = None;
            for step in 0..300i64 {
                let from = START + step * SECOND / 10;
                let to = from + SECOND / 10;
                let second = step / 10;
                feed(
                    &mut mixer,
                    0,
                    &mut mic,
                    from,
                    to,
                    1000 * (second % 5 + 1) as i16,
                );
                if matches!(second % 7, 3 | 4) {
                    mixer.advance_with_quiet(1, pc, to, true).unwrap();
                } else {
                    feed(
                        &mut mixer,
                        1,
                        &mut pc,
                        from,
                        to,
                        500 * (second % 3 + 1) as i16,
                    );
                }
                let space = if stalled && STALL.contains(&second) {
                    0
                } else {
                    MAX_BLOCK
                };
                mixer
                    .drain_recording_available(
                        to,
                        (to - START) as u64,
                        None,
                        &mut || Ok(space),
                        &mut |pcm, first, origin, mask| {
                            written.write(pcm, first, origin, mask);
                            Ok(())
                        },
                        &mut |gap| {
                            omissions.push(gap.frame);
                            Ok(())
                        },
                        &mut |_, _, _, _| {},
                    )
                    .unwrap();
                if step == 239 {
                    during = Some((mixer.waveform(), mixer.emitted));
                }
            }
            mixer
                .finish_recording(
                    30 * SECOND as u64,
                    &mut |pcm, first, origin, mask| {
                        written.write(pcm, first, origin, mask);
                        Ok(())
                    },
                    &mut |gap| {
                        omissions.push(gap.frame);
                        Ok(())
                    },
                )
                .unwrap();
            assert!(omissions.is_empty());
            (written, during.unwrap(), mixer.waveform())
        };
        let (plain, plain_during, plain_after) = run(false);
        let (stalled, stalled_during, stalled_after) = run(true);
        // 保存は止まっていたが、波形は24秒分すべて確定していて、止めなかった場合と同じ。
        assert!(stalled_during.1 <= 6 * u64::from(RATE));
        assert!(plain_during.1 > 20 * u64::from(RATE));
        assert_eq!(stalled_during.0.microphone.len(), 96);
        assert_eq!(stalled_during.0, plain_during.0);
        // 保存が戻ったあとの WAV と波形は、止めなかった場合と一致する。
        assert_eq!(stalled, plain);
        assert_eq!(stalled_after, plain_after);
        assert_eq!(stalled_after.microphone.len(), 120);
        assert_eq!(stalled_after.first_bin, 0);
    }

    #[test]
    fn waveform_skips_audio_the_wav_does_not_keep() {
        let mut mixer = LiveMixer::new();
        let mut mic = 0;
        feed(&mut mixer, 0, &mut mic, at(0), at(1), 16384);
        // 時刻を信用できない入力（観測時刻より60秒を超えて先）は、WAV に入らず波形にも出ない。
        mic += 1;
        let result = mixer
            .push_recording(
                0,
                1,
                mic,
                &[i16::MAX; 1600],
                at(100),
                at(100) + SECOND / 10,
                at(1),
            )
            .unwrap();
        assert_eq!(result.issue, Some(RecordingInputIssue::FutureTime));
        mixer.advance(0, mic, at(2)).unwrap();
        mixer.advance(1, 0, at(2)).unwrap();
        let expected = bins(&[(500, 4), (WAVEFORM_GAP, 4)]);
        assert_eq!(mixer.waveform().microphone, expected);
        // 確定した区間へ遅れて届いた音声は WAV には入るが、確定済みの値は変えない。
        mic += 1;
        let result = mixer
            .push_recording(
                0,
                1,
                mic,
                &[i16::MAX; 1600],
                at(1) + SECOND / 2,
                at(1) + SECOND * 6 / 10,
                at(2),
            )
            .unwrap();
        assert_eq!((result.discarded, result.issue), (0, None));
        assert_eq!(mixer.waveform().microphone, expected);
        mixer.advance(0, mic, at(3)).unwrap();
        mixer.advance(1, 0, at(3)).unwrap();
        assert_eq!(
            mixer.waveform().microphone,
            bins(&[(500, 4), (WAVEFORM_GAP, 8)])
        );
    }

    #[test]
    fn waveform_origin_is_the_first_accepted_audio_and_never_moves() {
        let mut mixer = LiveMixer::new();
        let (mut mic, mut pc) = (0, 0);
        feed(&mut mixer, 0, &mut mic, at(1), at(2), 16384);
        assert_eq!(mixer.waveform().origin_ns, Some(at(1)));
        // もう一方の入力の先頭が遅れて届いても、WAV の原点は早い側へずれるが波形は動かない。
        feed(&mut mixer, 1, &mut pc, at(1) - SECOND / 10, at(2), 8192);
        assert_eq!(mixer.origin, Some(at(1) - SECOND / 10));
        assert_eq!(mixer.waveform().origin_ns, Some(at(1)));
        mixer.advance(0, mic, at(2)).unwrap();
        let waveform = mixer.waveform();
        assert_eq!(waveform.microphone, [500; 4]);
        assert_eq!(waveform.system, [250; 4]);
    }

    /// 時計の揺れで補正の比が何通りも行き来しても、フィルターの表は作り直し分と同じ値を返し、
    /// 表は上限を超えず、最近使っていないものから外れる。
    #[test]
    fn filter_cache_returns_the_same_samples_as_a_fresh_filter() {
        let scale = u128::from(RATE);
        // 160 サンプルのスパンで、幅だけが少しずつ違う（10 ms 前後の 20 通り）。
        let widths: Vec<i64> = (0..20).map(|step| 10_000_000 + step * 700).collect();
        let build = || {
            let mut lane = Lane::default();
            let mut start = 1_000_000_000i64;
            for round in 0..60 {
                for index in 0..widths.len() {
                    let first = lane.received;
                    // 同じ幅が離れた位置で何度も現れるように並べる。
                    let width = widths[(index * 7 + round) % widths.len()];
                    let samples: Vec<i16> = (0..160)
                        .map(|n| (((first + n) * 37 % 4001) as i64 - 2000) as i16)
                        .collect();
                    lane.received += 160;
                    lane.spans.push_back(Span {
                        first,
                        start,
                        end: start + width,
                        samples,
                    });
                    start += width;
                }
            }
            lane
        };
        let mut cached = build();
        let mut fresh = build();
        let mut compared = 0;
        let spans = cached.spans.len();
        for index in (2..spans - 2).step_by(3) {
            let (start, end) = (cached.spans[index].start, cached.spans[index].end);
            for step in 0..8u128 {
                let time = start as u128 * scale + (end - start) as u128 * scale * step / 8;
                // 比較の側は、毎回フィルターを作り直す。
                fresh.filters.clear();
                let left = cached.sample(time, true);
                let right = fresh.sample(time, true);
                match (left, right) {
                    (Ok(Sample::Value(left)), Ok(Sample::Value(right))) => {
                        assert_eq!(left.to_bits(), right.to_bits(), "span {index} step {step}");
                        compared += 1;
                    }
                    (Ok(Sample::Missing), Ok(Sample::Missing)) => {}
                    (left, right) => panic!(
                        "unexpected sample pair {:?} / {:?}",
                        left.map(|_| ()),
                        right.map(|_| ())
                    ),
                }
                assert!(cached.filters.len() <= FILTER_CACHE);
            }
        }
        assert!(compared > 100, "the filter path was not exercised");
        assert_eq!(cached.filters.len(), FILTER_CACHE);
    }
}
