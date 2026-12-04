//! Frame ranges admitted from a saved recording's confirmed coverage.
use super::{KnownInput, RecordedAudioPlan};

pub(crate) const RATE: u64 = 16_000;
const MAX_FRAMES: u64 = ((i32::MAX as u64 - RATE) / 512) * 512;

pub(crate) type Runs = Vec<(u64, u64)>;

pub(crate) fn runs(source: &RecordedAudioPlan, known: &KnownInput) -> Result<Runs, String> {
    known.validate(source)?;
    let [track] = source.tracks.as_slice() else {
        return Err("文字起こしに共通会議音声が必要です".into());
    };
    let frames = track.total_frames()?;
    if track.kind != "processed" || track.sample_rate != RATE as u32 || track.start_us != 0 {
        return Err("文字起こし用 WAV の形式が一致しません".into());
    }
    if frames > MAX_FRAMES {
        return Err(
            "連続 VAD の入力上限（約37時間16分）を超えています。会議音声を分けてください".into(),
        );
    }
    let mut runs = Vec::new();
    let mut first = 0;
    for gap in known.gaps.iter().filter(|gap| !gap.recovered) {
        // フレームの一部でも保存済みの欠損に入る場合は除く。
        let from = (gap.start_us as u64 * RATE / 1_000_000).min(frames);
        let to = (gap.end_us as u64 * RATE).div_ceil(1_000_000).min(frames);
        if first < from {
            runs.push((first, from));
        }
        first = first.max(to);
    }
    if first < frames {
        runs.push((first, frames));
    }
    if runs.is_empty() {
        return Err("文字起こしできる保存済み音声がありません".into());
    }
    Ok(runs)
}
