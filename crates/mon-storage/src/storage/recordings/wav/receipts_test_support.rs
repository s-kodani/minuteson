//! 確定記録の整理を確かめる合成録音。実際の録音と同じ形式の記録を書く。
use super::*;
use crate::storage::recording_generations as generation_files;
use mon_core::capture::wav::MAX_CHECKPOINT_FRAMES;

const ORIGIN_NS: i64 = 1_000_000_000;

thread_local! {
    static EXAMINATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn count_examination() {
    EXAMINATIONS.set(EXAMINATIONS.get() + 1);
}

/// このスレッドで会議の行とファイルを調べた回数。
pub fn examinations() -> usize {
    EXAMINATIONS.get()
}

pub struct Capture {
    pub meeting_id: String,
    pub session_id: String,
    /// `meetings/<会議>/audio/<録音>` の実パス。
    pub base: PathBuf,
}

impl Capture {
    pub fn generation(&self, number: u32) -> PathBuf {
        self.base
            .join(generation_files::SOURCES)
            .join(format!("generation-{number:08}"))
    }
}

fn prepare(storage: &Storage) -> Capture {
    let meeting = storage.create_meeting("確定記録の整理").unwrap();
    let config = RecordingConfig {
        mode: "system".into(),
        backend: "coreaudio".into(),
        target_pids: vec![],
        microphone_device_uid: None,
        target_application_identity: None,
    };
    let session = storage
        .prepare_recording(&meeting.id, &config, &Uuid::new_v4().to_string())
        .unwrap();
    storage.mark_recording_started(&session.id).unwrap();
    // 録音プロセスの終了後、保存を待つ状態。
    storage.interrupt_recording(&session.id).unwrap();
    let base = storage
        .root()
        .join("meetings")
        .join(&meeting.id)
        .join("audio")
        .join(&session.id);
    std::fs::create_dir_all(&base).unwrap();
    Capture {
        meeting_id: meeting.id,
        session_id: session.id,
        base,
    }
}

/// 正常に停止した、世代を持たない単一 WAV の録音。
pub fn record(storage: &Storage, blocks: u32, frames: u64) -> Capture {
    assert!(frames <= MAX_CHECKPOINT_FRAMES);
    let capture = prepare(storage);
    let tip = generations::write_capture(
        &capture.base,
        &capture.session_id,
        ORIGIN_NS,
        blocks,
        frames,
    );
    write_manifest(
        &capture.base,
        &capture.session_id,
        &tip,
        u64::from(blocks) * frames,
    );
    capture
}

/// 録音プロセスが書く、停止まで取得できたことを示す manifest。
fn write_manifest(path: &Path, owner: &str, tip: &serde_json::Value, frames: u64) {
    let end = frames * 1_000_000 / 16000;
    Directory::open(path)
        .unwrap()
        .capture_json(
            "manifest.json",
            &serde_json::json!({
                "schemaVersion":5,"audioFormat":"wav","clockMappingSource":"single_wav_v1",
                "inputDiagnosticsState":"reported","recordingOwnerId":owner,
                "captureMode":"system","backend":"coreaudio","targetPIDs":[],"state":"saved","errors":[],
                "captureClock":{"domain":"mach_continuous_time","originUtcMs":1234567890000_i64,"uncertaintyNs":1000000},
                "captureEnd":{"method":"acquisition_closed","microphoneClosedUs":end,"systemClosedUs":end,"endUs":end},
                "singleWav":tip
            }),
            None,
        )
        .unwrap();
}

/// 通常の停止で終わった、世代が1つの録音。
pub fn record_stopped_generation(storage: &Storage, blocks: u32, frames: u64) -> Capture {
    assert!(frames <= MAX_CHECKPOINT_FRAMES);
    let capture = prepare(storage);
    let path = generation_files::allocate(&capture.base, &capture.session_id).unwrap();
    let ledger = generation_files::Ledger::read(
        &Directory::open(&capture.base).unwrap(),
        &capture.session_id,
    )
    .unwrap()
    .unwrap();
    let origin = ledger.generations[0]
        .started_ns
        .map_or(ORIGIN_NS, |value| value as i64);
    let tip = generations::write_capture(&path, &capture.session_id, origin, blocks, frames);
    write_manifest(&path, &capture.session_id, &tip, u64::from(blocks) * frames);
    generation_files::finish(&capture.base, &capture.session_id, true, true).unwrap();
    capture
}

/// 録音世代を持つ録音。各世代は 16 フレームの区間を 2 件持ち、
/// 指定は最初の世代の開始からの時刻差（ナノ秒）。
pub fn record_generations(storage: &Storage, offsets: &[i64]) -> Capture {
    record_generations_of(storage, offsets, 2, 16)
}

pub fn record_generations_of(
    storage: &Storage,
    offsets: &[i64],
    blocks: u32,
    frames: u64,
) -> Capture {
    let capture = prepare(storage);
    let mut first = None;
    for offset in offsets {
        let path = generation_files::allocate(&capture.base, &capture.session_id).unwrap();
        generation_files::finish(&capture.base, &capture.session_id, false, true).unwrap();
        // The offsets are relative to a fixed instant, not to how long this runner took.
        generation_files::pin_times(&capture.base, &capture.session_id, ORIGIN_NS as u64).unwrap();
        let ledger = generation_files::Ledger::read(
            &Directory::open(&capture.base).unwrap(),
            &capture.session_id,
        )
        .unwrap()
        .unwrap();
        let started = ledger
            .generations
            .last()
            .unwrap()
            .started_ns
            .map_or(ORIGIN_NS, |value| value as i64);
        let origin = *first.get_or_insert(started) + offset;
        generations::write_capture(&path, &capture.session_id, origin, blocks, frames);
    }
    capture
}

/// 名前が確定記録の形をしたファイルの連番。
pub fn receipts(directory: &Path) -> Vec<u32> {
    let mut found: Vec<u32> = std::fs::read_dir(directory)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().ok()?;
            let sequence = name.strip_prefix("wav-")?.strip_suffix(".json")?;
            (sequence.len() == 8).then(|| sequence.parse().ok())?
        })
        .collect();
    found.sort_unstable();
    found
}

/// 保存済みの録音の正本 WAV があるフォルダー。
pub fn canonical_directory(storage: &Storage, meeting: &str) -> PathBuf {
    let plan = storage.verify_canonical_audio(meeting, &|| false).unwrap();
    storage
        .meeting_mix_path(meeting, &plan.tracks[0])
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

/// 確定記録を削除しない以前の版と同じ状態で、録音を登録する。
pub fn register_without_retirement(storage: &Storage, capture: &Capture) {
    storage
        .finalize_available_recording(&capture.session_id, &|| false)
        .unwrap();
}

/// 通常の停止後の保存。
pub fn save(storage: &Storage, capture: &Capture) -> Vec<String> {
    storage
        .save_closed_recording_observed(&capture.session_id, &|_| {}, &|_| {})
        .unwrap()
}
