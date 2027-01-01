use super::*;
use crate::{local_engine::Fingerprint, transcription::asr::Segment};
use mon_core::char_times::{CharTimes, TimeSource};
use uuid::Uuid;

const POLICY: mon_native::process::Policy = mon_native::process::Purpose::Inference.policy();

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Record {
    Started {
        capability: String,
        attempt_id: Uuid,
    },
    Utterance {
        index: u64,
        first: u64,
        end: u64,
        segments: Vec<Segment>,
        /// 発話の開始からの、語ごとの時刻。
        #[serde(default)]
        tokens: Vec<Token>,
    },
    Progress {
        frames: u64,
        utterances: u64,
    },
    Finished {
        frames: u64,
        utterances: u64,
        empty_after_cut: u64,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Token {
    start_us: i64,
    text: String,
}

pub(super) struct Output {
    pub(super) segments: Vec<(Segment, Option<CharTimes>)>,
}

struct Staged<'a> {
    attempt: Attempt,
    times: TimeSource,
    ranges: &'a [(u64, u64)],
    cap: u64,
    count: u64,
    last_end: u64,
    last_progress: u64,
    run: usize,
    output: Option<Output>,
    finished: Option<(u64, u64)>,
}

impl Staged<'_> {
    fn read(
        &mut self,
        record: Record,
        progress: &mut impl FnMut(u64, u64) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.finished.is_some() {
            return Err("連続 VAD の完了後に結果が追加されました".into());
        }
        if let Record::Started {
            capability,
            attempt_id,
        } = record
        {
            if self.output.is_some() || capability != CAPABILITY || attempt_id != self.attempt.id {
                return Err("連続 VAD の試行が一致しません".into());
            }
            self.output = Some(Output {
                segments: Vec::new(),
            });
            return Ok(());
        }
        let output = self
            .output
            .as_mut()
            .ok_or("連続 VAD の試行開始記録がありません")?;
        match record {
            Record::Utterance {
                index,
                first,
                end,
                segments,
                tokens,
            } => {
                while self
                    .ranges
                    .get(self.run)
                    .is_some_and(|(_, last)| first >= *last)
                {
                    self.run += 1;
                }
                if index != self.count
                    || self.count >= MAX_UTTERANCES as u64
                    || first < self.last_end
                    || end <= first
                    || end - first > self.cap
                    || !self
                        .ranges
                        .get(self.run)
                        .is_some_and(|&(a, b)| a <= first && end <= b)
                    || segments.len() > MAX_UTTERANCES - output.segments.len()
                {
                    return Err("連続 VAD の発話範囲または件数が不正です".into());
                }
                let offset = (first * 1_000_000 / RATE) as i64;
                let limit = (end * 1_000_000 / RATE) as i64 - offset;
                let mut previous = 0;
                let single = segments.len() == 1;
                for mut segment in segments {
                    if segment.start_us < previous
                        || segment.end_us <= segment.start_us
                        || segment.end_us > limit
                        || segment.text.trim().is_empty()
                        || segment.text.chars().count() > 20_000
                    {
                        return Err("連続 VAD の発話内の時刻または本文が不正です".into());
                    }
                    previous = segment.end_us;
                    // 時刻は発言の開始からにする。本文と合わなければ、時刻なしで保存する。
                    let times = single
                        .then(|| {
                            CharTimes::from_tokens(
                                self.times,
                                &segment.text,
                                tokens
                                    .iter()
                                    .map(|t| (t.start_us - segment.start_us, t.text.as_str())),
                            )
                        })
                        .flatten();
                    segment.start_us += offset;
                    segment.end_us += offset;
                    output.segments.push((segment, times));
                }
                self.count += 1;
                self.last_end = end;
            }
            Record::Progress { frames, utterances } => {
                self.attempt
                    .validate(
                        self.attempt.id,
                        Event::Progress(Progress::ReazonSpeechVad {
                            consumed_input_frames: frames,
                            finalized_utterances: utterances,
                        }),
                    )
                    .map_err(|_| "連続 VAD の進捗が固定した入力範囲を超えています")?;
                if frames < self.last_progress || utterances != self.count {
                    return Err("連続 VAD の進捗とステージ済みの結果が一致しません".into());
                }
                self.last_progress = frames;
                progress(frames, utterances)?;
            }
            Record::Finished {
                frames,
                utterances,
                empty_after_cut,
            } => {
                if frames != self.last_progress
                    || utterances != self.count
                    || empty_after_cut > utterances
                {
                    return Err("連続 VAD の完了記録が一致しません".into());
                }
                self.finished = Some((frames, empty_after_cut));
            }
            Record::Started { .. } => unreachable!(),
        }
        Ok(())
    }
}

pub(super) fn run(
    engine: &AsrConfig,
    worker: &Fingerprint,
    wave: &super::super::input::Input,
    directory: &Path,
    ranges: &[(u64, u64)],
    attempt: Attempt,
    seconds: u64,
    cancelled: &impl Fn() -> bool,
    mut progress: impl FnMut(u64, u64) -> Result<(), String>,
) -> Result<Option<Output>, String> {
    let create = |name: &str| -> Result<File, String> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.join(name))
            .map_err(|error| error.to_string())
    };
    serde_json::to_writer(create("runs.json")?, ranges).map_err(|error| error.to_string())?;
    let path = directory.join("staged.jsonl");
    drop(create("staged.jsonl")?);
    let mut result = BufReader::new(File::open(&path).map_err(|error| error.to_string())?);
    let cancel = directory.join("cancel");
    let stderr = directory.join("stderr.log");
    let watched = StableFile::watch(worker)?;
    let mut launch =
        OwnedCommand::for_purpose(&worker.path, mon_native::process::Purpose::Inference)?;
    let command = &mut launch.command;
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::null())
        .stdout(create("stdout.log")?)
        .stderr(create("stderr.log")?)
        .args(["--mon-continuous-vad-v1", "1", "--vad-lookahead", "0"])
        .arg("--decode-seconds")
        .arg(seconds.to_string())
        .arg("--attempt-id")
        .arg(attempt.id.to_string())
        .arg("--cancel")
        .arg(&cancel)
        .arg("--runs")
        .arg(directory.join("runs.json"))
        .arg("--output")
        .arg(path)
        .arg("--file")
        .arg(&wave.proof.path);
    transducer::engine_args(command, engine)?;
    crate::local_engine::native_environment(command);
    if cancelled() {
        return Ok(None);
    }
    let mut child = launch.spawn().map_err(|error| error.to_string())?;
    let started = Instant::now();
    let mut heartbeat = started;
    let mut line = Vec::new();
    let mut read_bytes = 0;
    let mut staged = Staged {
        attempt,
        times: super::time_source(engine),
        ranges,
        cap: seconds * RATE,
        count: 0,
        last_end: 0,
        last_progress: 0,
        run: 0,
        output: None,
        finished: None,
    };
    loop {
        if cancelled() {
            staged.attempt.request_cancel();
            if create("cancel").is_ok() {
                let until = Instant::now() + Duration::from_millis(75);
                while Instant::now() < until {
                    if child
                        .child
                        .try_wait()
                        .map_err(|error| error.to_string())?
                        .is_some()
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            drop(child);
            staged
                .attempt
                .validate(staged.attempt.id, Event::Cancelled)
                .map_err(|_| "連続 VAD の取消状態が一致しません")?;
            return Ok(None);
        }
        let status = child.child.try_wait().map_err(|error| error.to_string())?;
        let limit = MAX_LINE + 1 - line.len() as u64;
        let read = (&mut result)
            .take(limit)
            .read_until(b'\n', &mut line)
            .map_err(|error| error.to_string())?;
        read_bytes += read as u64;
        if read_bytes > MAX_BYTES
            || line.len() as u64 > MAX_LINE
            || result
                .get_ref()
                .metadata()
                .map_err(|error| error.to_string())?
                .len()
                > MAX_BYTES
            || std::fs::metadata(&stderr)
                .map_err(|error| error.to_string())?
                .len()
                > POLICY.stderr_bytes
            || std::fs::metadata(directory.join("stdout.log"))
                .map_err(|error| error.to_string())?
                .len()
                > POLICY.stdout_bytes
        {
            return Err("連続 VAD の出力が上限を超えました".into());
        }
        if line.last() == Some(&b'\n') {
            staged.read(
                serde_json::from_slice(&line).map_err(|e| e.to_string())?,
                &mut progress,
            )?;
            line.clear();
            heartbeat = Instant::now();
            continue;
        }
        if let Some(status) = status {
            if !status.success() {
                return Err(format!(
                    "{} の連続 VAD に失敗しました: {status}",
                    super::model_name(engine)
                ));
            }
            if !line.is_empty() {
                return Err("連続 VAD の結果が途中で切れています".into());
            }
            break;
        }
        if POLICY.expired(heartbeat.elapsed(), None) {
            return Err("連続 VAD の進捗が制限時間内に届きませんでした".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let (frames, empty) = staged.finished.ok_or("連続 VAD の完了記録がありません")?;
    staged
        .attempt
        .validate(
            staged.attempt.id,
            Event::Finished {
                consumed_input_frames: frames,
                output_bytes: read_bytes,
            },
        )
        .map_err(|_| "連続 VAD の最終結果が固定した条件と一致しません")?;
    watched.verify()?;
    wave.verify(cancelled)?;
    if empty > 0 {
        // 11afbd00 の強制確定直後に想定される上流警告。更新時に再検証する。
        crate::internal_logs::detail(
            crate::internal_logs::current_context("transcription"),
            "vad_forced_endpoint",
            "info",
            started.elapsed(),
            &format!("強制分割の既知の境界で sherpa-onnx が返した空区間 {empty} 件（Invalid n）"),
        );
    }
    Ok(staged.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcription_continuous_stage_rejects_invalid_time_and_progress() {
        let attempt = Attempt::new(
            Mode::ReazonSpeechContinuousVad,
            NonZeroU64::new(2000).unwrap(),
            NonZeroU64::new(MAX_BYTES).unwrap(),
        );
        let id = attempt.id;
        let mut staged = Staged {
            attempt,
            times: TimeSource::ReazonSpeech,
            ranges: &[(0, 1000), (2000, 3000)],
            cap: 1000,
            count: 0,
            last_end: 0,
            last_progress: 0,
            run: 0,
            output: None,
            finished: None,
        };
        let progress = &mut |_, _| Ok(());
        staged
            .read(
                Record::Started {
                    capability: CAPABILITY.into(),
                    attempt_id: id,
                },
                progress,
            )
            .unwrap();
        for (first, end) in [(5, 5), (5, 1001), (999, 2001)] {
            assert!(staged
                .read(
                    Record::Utterance {
                        index: 0,
                        first,
                        end,
                        segments: vec![],
                        tokens: vec![]
                    },
                    progress
                )
                .is_err());
        }
        staged
            .read(
                Record::Utterance {
                    index: 0,
                    first: 0,
                    end: 512,
                    segments: vec![],
                    tokens: vec![],
                },
                progress,
            )
            .unwrap();
        for record in [
            Record::Utterance {
                index: 1,
                first: 511,
                end: 550,
                segments: vec![],
                tokens: vec![],
            },
            Record::Progress {
                frames: 512,
                utterances: 0,
            },
            Record::Finished {
                frames: 2000,
                utterances: 1,
                empty_after_cut: 1,
            },
        ] {
            assert!(staged.read(record, progress).is_err());
        }
        staged
            .read(
                Record::Progress {
                    frames: 2000,
                    utterances: 1,
                },
                progress,
            )
            .unwrap();
        assert!(staged
            .read(
                Record::Progress {
                    frames: 1000,
                    utterances: 1
                },
                progress
            )
            .is_err());
        staged
            .read(
                Record::Finished {
                    frames: 2000,
                    utterances: 1,
                    empty_after_cut: 1,
                },
                progress,
            )
            .unwrap();
        assert!(staged
            .read(
                Record::Progress {
                    frames: 2000,
                    utterances: 1
                },
                progress
            )
            .is_err());
    }

    #[test]
    fn transcription_continuous_utterances_keep_the_time_of_each_character() {
        let attempt = Attempt::new(
            Mode::ReazonSpeechContinuousVad,
            NonZeroU64::new(48_000).unwrap(),
            NonZeroU64::new(MAX_BYTES).unwrap(),
        );
        let id = attempt.id;
        let mut staged = Staged {
            attempt,
            times: TimeSource::Haas,
            ranges: &[(0, 48_000)],
            cap: 16_000,
            count: 0,
            last_end: 0,
            last_progress: 0,
            run: 0,
            output: None,
            finished: None,
        };
        let started =
            format!(r#"{{"type":"started","capability":"{CAPABILITY}","attemptId":"{id}"}}"#);
        for line in [
            started.as_str(),
            // 語の時刻は発話の開始から。本文は0.1秒から始まる。
            r#"{"type":"utterance","index":0,"first":0,"end":16000,"segments":[{"startUs":100000,"endUs":1000000,"text":"今日は"}],"tokens":[{"startUs":100000,"text":" 今日"},{"startUs":500000,"text":"は"}]}"#,
            // 語をつないだ文字が本文と違う・時刻のない以前の形は、時刻なしで受け取る。
            r#"{"type":"utterance","index":1,"first":16000,"end":32000,"segments":[{"startUs":0,"endUs":1000000,"text":"晴れ"}],"tokens":[{"startUs":0,"text":"雨"}]}"#,
            r#"{"type":"utterance","index":2,"first":32000,"end":48000,"segments":[{"startUs":0,"endUs":1000000,"text":"晴れ"}]}"#,
        ] {
            staged
                .read(serde_json::from_str(line).unwrap(), &mut |_, _| Ok(()))
                .unwrap();
        }
        let segments = staged.output.unwrap().segments;
        let times = segments[0].1.as_ref().unwrap();
        assert_eq!(times.source(), TimeSource::Haas);
        assert_eq!(times.offsets_us().collect::<Vec<_>>(), [0, 0, 400_000]);
        assert_eq!(segments[1].0.start_us, 1_000_000);
        assert!(segments[1].1.is_none() && segments[2].1.is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn transcription_continuous_worker_stderr_warning_does_not_fail_and_cancel_reaps() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let path = root.join("worker");
        std::fs::write(&path, r#"#!/bin/sh
test "$PWD" = / || exit 2
while [ "$#" -ge 2 ]; do
  case "$1" in
    --file|--model|--cancel|--runs|--output|--decoder|--joiner|--tokens|--library|--vad)
      case "$2" in /*) ;; *) exit 2;; esac;;
  esac
  case "$1" in
    --output) output="$2";;
    --attempt-id) attempt="$2";;
  esac
  shift 2
done
printf '{"type":"started","capability":"continuous_vad_v1","attemptId":"%s"}\n' "$attempt" > "$output"
printf 'sherpa-onnx circular-buffer.cc:Get Invalid n: -1\n' >&2
printf '{"type":"utterance","index":0,"first":0,"end":8000,"segments":[]}\n' >> "$output"
printf '{"type":"progress","frames":8000,"utterances":1}\n' >> "$output"
if [ -f "$(dirname "$0")/stall" ]; then
  sleep 30
fi
printf '{"type":"progress","frames":16000,"utterances":1}\n' >> "$output"
printf '{"type":"finished","frames":16000,"utterances":1,"emptyAfterCut":1}\n' >> "$output"
"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let wave = root.join("input.wav");
        crate::test_support::write_wave(&wave);
        let cancelled = std::cell::Cell::new(false);
        let fingerprint = Fingerprint::capture(&path, &|| false).unwrap();
        let engine = AsrConfig {
            executable: Some(fingerprint.clone()),
            model: fingerprint.clone(),
            vad_model: Some(fingerprint.clone()),
            vad_options: None,
            threads: 1,
            use_gpu: false,
            backend: Some(asr::BackendBinding {
                id: asr::TRANSDUCER.into(),
                files: ["decoder", "joiner", "tokens", "library"]
                    .into_iter()
                    .map(|slot| (slot.into(), fingerprint.clone()))
                    .collect(),
            }),
        };
        let wave = super::super::super::input::Input::new(&wave, 0, 16000, &|| false).unwrap();
        let long_root = root.join("nested".repeat(38));
        std::fs::create_dir(&long_root).unwrap();
        for stall in [false, true, false] {
            let marker = root.join("stall");
            if stall {
                std::fs::write(&marker, []).unwrap();
            } else if marker.exists() {
                std::fs::remove_file(&marker).unwrap();
            }
            cancelled.set(false);
            let mut last = (0, 0);
            let stage = tempfile::tempdir_in(&long_root).unwrap();
            let attempt = Attempt::new(
                Mode::ReazonSpeechContinuousVad,
                NonZeroU64::new(16000).unwrap(),
                NonZeroU64::new(MAX_BYTES).unwrap(),
            );
            let started = Instant::now();
            let output = run(
                &engine,
                &fingerprint,
                &wave,
                stage.path(),
                &[(0, 16000)],
                attempt,
                15,
                &|| cancelled.get(),
                |frames, count| {
                    if last.0 == 0 {
                        assert_eq!((frames, count), (8000, 1));
                    }
                    last = (frames, count);
                    cancelled.set(stall);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(output.is_none(), stall);
            assert_eq!(last, (if stall { 8000 } else { 16000 }, 1));
            assert!(started.elapsed() < Duration::from_secs(10));
            stage.close().unwrap();
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    #[ignore = "Windows 用の固定実モデル・連続 VAD ワーカー・260 秒の合成 WAV が必要"]
    fn transcription_continuous_real_windows() {
        let path = |key| std::path::PathBuf::from(std::env::var_os(key).expect(key));
        let package = path("MON_REAZON_CONTINUOUS_MODEL");
        let fingerprint = |path: &Path| Fingerprint::capture(path, &|| false).unwrap();
        let executable = fingerprint(&path("MON_REAZON_CONTINUOUS_WORKER"));
        let model = |name| fingerprint(&package.join("models").join(name));
        let engine = AsrConfig {
            executable: Some(executable.clone()),
            model: model("encoder.int8.onnx"),
            vad_model: Some(model("silero_vad.onnx")),
            vad_options: Some(asr::find(asr::TRANSDUCER).unwrap().descriptor().default_vad),
            threads: 4,
            use_gpu: false,
            backend: Some(asr::BackendBinding {
                id: asr::TRANSDUCER.into(),
                files: [
                    ("decoder", model("decoder.onnx")),
                    ("joiner", model("joiner.int8.onnx")),
                    ("tokens", model("tokens.txt")),
                    (
                        "library",
                        fingerprint(&package.join("lib/sherpa-onnx-c-api.dll")),
                    ),
                ]
                .into_iter()
                .map(|(slot, file)| (slot.into(), file))
                .collect(),
            }),
        };
        let frames = 260 * RATE;
        let wave = super::super::super::input::Input::new(
            &path("MON_REAZON_CONTINUOUS_WAV"),
            0,
            frames,
            &|| false,
        )
        .unwrap();
        let mut first_progress = None;
        for cancel_after_progress in [true, false] {
            let stage = tempfile::tempdir().unwrap();
            let attempt = Attempt::new(
                Mode::ReazonSpeechContinuousVad,
                NonZeroU64::new(frames).unwrap(),
                NonZeroU64::new(MAX_BYTES).unwrap(),
            );
            let cancel = std::cell::Cell::new(false);
            let mut progress = None;
            let result = run(
                &engine,
                &executable,
                &wave,
                stage.path(),
                &[(0, frames)],
                attempt,
                *UTTERANCE_SECONDS.end(),
                &|| cancel.get(),
                |input, utterances| {
                    if progress.is_none() {
                        if cancel_after_progress {
                            first_progress = Some((input, utterances));
                        } else {
                            assert_eq!(first_progress, Some((input, utterances)));
                        }
                    }
                    progress = Some((input, utterances));
                    cancel.set(cancel_after_progress);
                    Ok(())
                },
            )
            .unwrap();
            if cancel_after_progress {
                assert!(result.is_none());
            } else {
                assert_eq!(progress, Some((frames, 3)));
                let output = result.unwrap();
                assert!(output.segments.len() >= 3);
                assert!(output
                    .segments
                    .windows(2)
                    .all(|pair| pair[0].0.end_us <= pair[1].0.start_us));
            }
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "macOS 用の固定実モデル・連続VADワーカー・日本語の合成音声が必要"]
    fn transcription_continuous_real_native_forced_boundary() {
        let path = |key| std::path::PathBuf::from(std::env::var_os(key).expect(key));
        let package = path("MON_REAZON_CONTINUOUS_MODEL");
        let fixtures = path("MON_REAZON_CONTINUOUS_FIXTURES");
        let fingerprint = |path: &Path| Fingerprint::capture(path, &|| false).unwrap();
        let executable = fingerprint(&path("MON_REAZON_CONTINUOUS_WORKER"));
        let model = |name| fingerprint(&package.join("models").join(name));
        let engine = AsrConfig {
            executable: Some(executable.clone()),
            model: model("encoder.int8.onnx"),
            vad_model: Some(model("silero_vad.onnx")),
            vad_options: Some(asr::find(asr::TRANSDUCER).unwrap().descriptor().default_vad),
            threads: 4,
            use_gpu: false,
            backend: Some(asr::BackendBinding {
                id: asr::TRANSDUCER.into(),
                files: [
                    ("decoder", model("decoder.onnx")),
                    ("joiner", model("joiner.int8.onnx")),
                    ("tokens", model("tokens.txt")),
                    (
                        "library",
                        fingerprint(&package.join("lib/libsherpa-onnx-c-api.dylib")),
                    ),
                ]
                .into_iter()
                .map(|(slot, file)| (slot.into(), file))
                .collect(),
            }),
        };
        for (name, frames) in [("near-end", 272_000), ("dense", 1_152_000)] {
            let wave = super::super::super::input::Input::new(
                &fixtures.join(format!("{name}.wav")),
                0,
                frames,
                &|| false,
            )
            .unwrap();
            let stage = tempfile::tempdir().unwrap();
            let attempt = Attempt::new(
                Mode::ReazonSpeechContinuousVad,
                NonZeroU64::new(frames).unwrap(),
                NonZeroU64::new(MAX_BYTES).unwrap(),
            );
            let result = run(
                &engine,
                &executable,
                &wave,
                stage.path(),
                &[(0, frames)],
                attempt,
                15, // short enough to cut the fixtures
                &|| false,
                |_, _| Ok(()),
            )
            .unwrap()
            .unwrap();
            assert!(result
                .segments
                .windows(2)
                .all(|pair| pair[0].0.end_us <= pair[1].0.start_us));
            let staged = std::fs::read_to_string(stage.path().join("staged.jsonl")).unwrap();
            let utterances = staged
                .lines()
                .map(|line| serde_json::from_str::<Record>(line).unwrap())
                .filter_map(|record| {
                    if let Record::Utterance { first, end, .. } = record {
                        Some((first, end))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            if name == "near-end" {
                assert!(std::fs::read_to_string(stage.path().join("stderr.log"))
                    .unwrap()
                    .contains("Invalid n"));
                assert!(matches!(
                    serde_json::from_str::<Record>(staged.lines().last().unwrap()).unwrap(),
                    Record::Finished {
                        empty_after_cut: 1,
                        ..
                    }
                ));
                let [(0, cut), (next, 272_000)] = utterances[..] else {
                    panic!("{utterances:?}");
                };
                assert!(cut <= 15 * RATE && next > cut + RATE / 2, "{utterances:?}");
            } else {
                assert!(utterances.len() > 2);
                assert!(utterances.windows(2).all(|pair| pair[0].1 == pair[1].0));
            }
        }
    }
}
