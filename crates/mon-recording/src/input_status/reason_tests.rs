//! 入力が途切れた理由の一覧（input-reasons.json）と、Rust の読み取り・Swift の列挙型・
//! Windows の録音が使う文字列を照合する。画面の一覧は app/tests/input-reasons.test.ts が照合する。
use super::{MICROPHONE_REASONS, SYSTEM_REASONS};
use std::{collections::BTreeSet, fs, path::Path};

fn source(relative: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)).unwrap()
}

fn shared(input: &str) -> BTreeSet<String> {
    let list: serde_json::Value =
        serde_json::from_str(include_str!("../../input-reasons.json")).unwrap();
    list[input]
        .as_array()
        .unwrap()
        .iter()
        .map(|reason| reason.as_str().unwrap().to_owned())
        .collect()
}

fn swift_cases(name: &str) -> BTreeSet<String> {
    let file = source("../../probes/macos-capture/Sources/MONMacOSCapture/InputStatus.swift");
    let body = file
        .split_once(&format!("enum {name}: String"))
        .unwrap_or_else(|| panic!("{name} is missing"))
        .1
        .split_once('}')
        .unwrap()
        .0;
    body.lines()
        .filter_map(|line| line.trim().strip_prefix("case "))
        // 生の値を省くと、このテストが照合できないまま理由が増えるため必須にする。
        .map(|case| {
            case.split_once("= \"")
                .and_then(|(_, value)| value.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{name} needs an explicit raw value: {case}"))
                .to_owned()
        })
        .collect()
}

/// 録音側の呼び出し `acquisition_failed`・`detach`・`lost` の第1引数にある文字列。
fn windows_reasons() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../probes/windows-capture");
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "h") {
            continue;
        }
        let file = fs::read_to_string(path).unwrap();
        for call in ["acquisition_failed(", "detach(", "lost("] {
            for (start, _) in file.match_indices(call) {
                let preceding = file[..start].chars().next_back();
                if preceding.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                let mut depth = 0;
                let mut quoted: Option<String> = None;
                for c in file[start + call.len()..].chars() {
                    if let Some(value) = &mut quoted {
                        if c == '"' {
                            found.insert(quoted.take().unwrap());
                        } else {
                            value.push(c);
                        }
                        continue;
                    }
                    match c {
                        '"' => quoted = Some(String::new()),
                        '(' => depth += 1,
                        ')' if depth == 0 => break,
                        ')' => depth -= 1,
                        ',' if depth == 0 => break,
                        _ => {}
                    }
                }
            }
        }
    }
    found
}

#[test]
fn every_implementation_uses_the_shared_interruption_reasons() {
    let set = |list: &[&str]| {
        list.iter()
            .map(|r| (*r).to_owned())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(set(&MICROPHONE_REASONS), shared("microphone"), "Rust");
    assert_eq!(set(&SYSTEM_REASONS), shared("system"), "Rust");
    assert_eq!(
        swift_cases("MicrophoneInterruption"),
        shared("microphone"),
        "Swift"
    );
    // application_unavailable は過去の記録を読むためだけに残し、どのヘルパーも書かない。
    let mut written = shared("system");
    assert!(written.remove("application_unavailable"));
    assert_eq!(swift_cases("SystemInterruption"), written, "Swift");
    let windows = windows_reasons();
    let all: BTreeSet<_> = shared("microphone").union(&written).cloned().collect();
    let unknown: Vec<_> = windows.difference(&all).collect();
    assert!(unknown.is_empty(), "Windows: {unknown:?}");
    // 読み取りが空振りしていないこと。
    for reason in [
        "device_disconnected",
        "stream_stopped",
        "invalid_audio_data",
    ] {
        assert!(windows.contains(reason), "Windows: {reason} was not found");
    }
}
