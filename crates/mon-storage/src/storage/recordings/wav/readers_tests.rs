//! 同じ確定記録を、書く側（`WavPrefix`）・録音中の確認（`Cursor`）・復旧・整理の
//! 4つの読み手に通し、判定の一致と、意図した違いを固定する。
use super::tests::fixture;
use super::*;
use mon_core::capture::wav::{WavPrefix, MAX_CHECKPOINT_FRAMES};
use serde_json::{json, Value};

const ORIGIN: i64 = 1_000_000_000;

struct Spec {
    frames: u64,
    edit: fn(&mut Value, u64),
}

fn audio(frames: u64) -> Spec {
    Spec {
        frames,
        edit: |_, _| {},
    }
}

fn omission(receipt: &mut Value, end: u64) {
    receipt["omittedCapture"] = json!({"frame":end,"startNanoseconds":1,"endNanoseconds":2});
}

fn edited(frames: u64, edit: fn(&mut Value, u64)) -> Spec {
    Spec { frames, edit }
}

#[derive(Debug, PartialEq, Eq)]
struct Verdicts {
    /// 書く側が受け付けた件数。
    writer: usize,
    /// 録音中の確認が全件を受け付けたか。
    cursor: bool,
    /// 復旧が音声として残す件数と、診断情報を確かめられたか。
    recovery: (usize, bool),
    /// 整理がつながりを確かめられたか。
    tidy: bool,
}

fn verdicts(specs: &[Spec]) -> Verdicts {
    let (_root, storage, session, base) = fixture(true);
    let total: u64 = specs.iter().map(|spec| spec.frames).sum();
    // 実体を保ったまま中身を入れ替える。PCM はすべて 0。
    let mut file = File::options()
        .write(true)
        .truncate(true)
        .open(base.join("recording.wav"))
        .unwrap();
    file.write_all(&crate::audio::wave::streaming_header(total).unwrap())
        .unwrap();
    file.write_all(&vec![0; total as usize * 2]).unwrap();
    drop(file);
    let mut frames = 0;
    let mut chain: Option<String> = None;
    let mut entries = Vec::new();
    let mut omitted = false;
    for (index, spec) in specs.iter().enumerate() {
        let end = frames + spec.frames;
        let mut receipt = json!({"schemaVersion":1,"ownerId":session.id,"sequence":index + 1,
            "frameStart":frames,"frames":spec.frames,"captureOriginNanoseconds":ORIGIN,
            "pcmSHA256":mon_core::hash::sha256_hex(vec![0; spec.frames as usize * 2]),
            "previousEntrySHA256":chain,"missingRanges":[],"coverageFrames":[0,0]});
        (spec.edit)(&mut receipt, end);
        omitted |= !receipt["omittedCapture"].is_null();
        let bytes = serde_json::to_vec(&receipt).unwrap();
        chain = Some(mon_core::hash::sha256_hex(&bytes));
        let path = base.join(format!("wav-{:08}.json", index + 1));
        std::fs::write(&path, &bytes).unwrap();
        #[cfg(windows)]
        crate::windows_files::set_private(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        entries.push(bytes);
        frames = end;
    }
    let mut tip = json!({"schemaVersion":1,"ownerId":session.id,"fileName":"recording.wav",
        "frames":frames,"checkpoints":specs.len(),"lastEntrySHA256":chain,
        "captureOriginNanoseconds":ORIGIN,"producerClosed":true});
    if omitted {
        tip["hasOmissions"] = true.into();
    }
    std::fs::write(
        base.join("single-wav.json"),
        serde_json::to_vec(&tip).unwrap(),
    )
    .unwrap();

    let mut prefix = WavPrefix::default();
    let mut writer = 0;
    for bytes in &entries {
        match prefix.prepare(bytes) {
            Ok(commit) => prefix = commit.next,
            Err(_) => break,
        }
        writer += 1;
    }
    let cursor = Cursor::default()
        .read(&base, &session.id, &|| false)
        .is_ok();
    let directory = Directory::open(&base).unwrap();
    let recovery = match recovery::inspect(&storage, &directory, &session.id, false, &|| false) {
        Ok(verified) => (
            verified.tip.checkpoints as usize,
            verified.diagnostics_known,
        ),
        Err(_) => (0, false),
    };
    let anchor = serde_json::from_value(tip).unwrap();
    let tidy = receipts::proven_receipts(&directory, &session.id, &anchor, &|| false)
        .is_ok_and(|proven| proven.is_some_and(|proven| proven.len() == specs.len()));
    Verdicts {
        writer,
        cursor,
        recovery,
        tidy,
    }
}

fn accepted(count: usize) -> Verdicts {
    Verdicts {
        writer: count,
        cursor: true,
        recovery: (count, true),
        tidy: true,
    }
}

/// 音声の範囲が不正な記録は、音声を読む3つが同じ位置で打ち切る。
/// 整理はつながりと所属だけを見る。
fn cut_before_second(diagnostics_known: bool) -> Verdicts {
    Verdicts {
        writer: 1,
        cursor: false,
        recovery: (1, diagnostics_known),
        tidy: true,
    }
}

#[test]
fn readers_agree_on_zero_frame_and_omission_boundaries() {
    assert_eq!(verdicts(&[audio(64), audio(64)]), accepted(2));
    assert_eq!(
        verdicts(&[audio(64), edited(64, omission), edited(0, omission)]),
        accepted(3)
    );
    // 復旧の診断情報は、残した長さが末尾位置の長さと同じなら確認済みになる。
    assert_eq!(verdicts(&[audio(64), audio(0)]), cut_before_second(true));
    assert_eq!(
        verdicts(&[
            audio(64),
            edited(0, |receipt, end| {
                omission(receipt, end);
                receipt["pcmSHA256"] = "0".repeat(64).into();
            })
        ]),
        cut_before_second(true)
    );
    // 先頭の0フレームは、省略があっても認めない。
    assert_eq!(
        verdicts(&[edited(0, omission), audio(64)]),
        Verdicts {
            writer: 0,
            cursor: false,
            recovery: (0, false),
            tidy: true,
        }
    );
}

#[test]
fn readers_agree_on_size_limits() {
    assert_eq!(verdicts(&[audio(MAX_CHECKPOINT_FRAMES)]), accepted(1));
    assert_eq!(
        verdicts(&[audio(64), audio(MAX_CHECKPOINT_FRAMES + 1)]),
        cut_before_second(false)
    );
    // 1件の大きさの上限を超える記録は、整理を含む4つとも認めない。
    let oversized = edited(20_000, |receipt, end| {
        let start = end - 20_000;
        receipt["missingRanges"] = (0..8_000)
            .map(|index| json!([start + index * 2, start + index * 2 + 1]))
            .collect();
    });
    assert_eq!(
        verdicts(&[audio(64), oversized]),
        Verdicts {
            writer: 1,
            cursor: false,
            recovery: (1, false),
            tidy: false,
        }
    );
}

#[test]
fn only_recovery_keeps_audio_whose_diagnostics_are_broken() {
    let kept = Verdicts {
        writer: 1,
        cursor: false,
        recovery: (2, false),
        tidy: true,
    };
    let cases: [fn(&mut Value, u64); 4] = [
        |receipt, end| {
            receipt["omittedCapture"] =
                json!({"frame":end + 1,"startNanoseconds":1,"endNanoseconds":2});
        },
        |receipt, _| receipt["coverageFrames"] = json!([u32::MAX, 0]),
        |receipt, _| receipt["missingRanges"] = json!([[0, 1]]),
        |receipt, _| receipt["captureOriginNanoseconds"] = json!(ORIGIN + 1),
    ];
    for edit in cases {
        assert_eq!(verdicts(&[audio(64), edited(64, edit)]), kept);
    }
    // 知らない項目は、復旧だけが読み飛ばす。
    assert_eq!(
        verdicts(&[
            audio(64),
            edited(64, |receipt, _| receipt["future"] = true.into())
        ]),
        Verdicts {
            writer: 1,
            cursor: false,
            recovery: (2, true),
            tidy: true,
        }
    );
}
