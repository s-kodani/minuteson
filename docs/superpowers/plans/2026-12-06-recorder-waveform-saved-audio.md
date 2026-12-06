---
type: Guide
title: "ミニパネルの波形を保存音声から作る実装計画"
description: "合成処理の波形区間、音量値ファイルの第2版、両OSの発行、画面の作業分担と検証の手順。"
tags: [capture, recording, ui]
status: draft
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/897e122379aee5a30dc7a530596cf831b2cce907/docs/superpowers/specs/2026-12-06-recorder-waveform-saved-audio-design.md"
---

# ミニパネルの波形を保存音声から作る Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** ミニパネルの波形を、保存用 WAV を作る共通の合成処理で集計した時刻付きの区間から描き、保存した音声は必ず棒になり、PC 音声の再生なしは「無音」として描く。

**Architecture:** `crates/mon-core` の `LiveMixer` が WAV にフレームを書く時点で入力ごとの 250ms 区間を集計し、FFI で両 OS の録音処理に渡す。録音処理は `input-levels.json` schemaVersion 2 として発行し、`mon-media` の読み取りが厳密に検証し、画面は区間番号で履歴を埋めて 1 秒遅れで描く。

**Tech Stack:** Rust（mon-core / mon-capture-ffi / mon-media、cbindgen）、C++（Windows 録音ヘルパー、CTest）、Swift（macOS 録音ヘルパー、XCTest）、TypeScript/React（node:test、Chromium のブラウザー検査）。

**Spec:** `docs/superpowers/specs/2026-12-06-recorder-waveform-saved-audio-design.md`（承認済み。各タスクの実装者は必ず読むこと）

## Global Constraints

- 区間幅 `binMs` = 250（4,000 フレーム @16 kHz）、保持 120 区間、表示 64 本、表示遅延 1,000ms（実測で決定、上限 1,500ms、両 OS 同じ値）。
- `bins` の要素：0〜1000 の整数（最大振幅 ×1000 の切り上げ、0 は厳密に 0 のときだけ）／`-1`（無音、`system` のみ）／`null`（空白）。
- `input-levels.json` は schemaVersion 2 のみ。全体 16 KiB 以内。
- 保存する WAV の内容（音声・coverage・省略範囲・確定）を変えない。既存の `LiveMixer::advance` と `mon_wav_mixer_advance` の意味を変えない。
- 5秒テストの表示・判定は変えない（`waveform: null`、`quiet` を出さない）。
- Windows と macOS で機能差を作らない。差が必要になったらコーディネーターに `ask` で確認する。
- 画面の変更はマージ前に変更前後のスクリーンショットをユーザーに見せて許可を取る（タスク 6）。
- Rust を変更したら、コミット前に `cargo fmt --all` を実行し `cargo fmt --all --check` を通す。
- 検証用の生成物・ログ・補助スクリプト・一時ターゲットは `output/recorder-waveform/` に置く。リポジトリ直下や `tools/` に置かない。コミット前に `git status` で意図しない未追跡ファイルがないことを確かめ、検証後に不要物を削除する。
- フロントエンドのテストが Rust のソースを読むことがあるので、Rust を変えたタスクも `app` で `node --experimental-strip-types --test tests/*.test.ts` を通す。
- 製品ビルドの確認として `cargo check --workspace --locked` を通す（テスト用 feature なし）。

## Review Focus

1. **録音開始直後（合成処理の原点が未確定）**：`waveform` は `null`、画面は空の波形のまま壊れない。→ タスク 1・2・5 のテスト。
2. **省略範囲（停止時・経過時間の予算超過）が 120 区間を超えて一度に進む**：リングが壊れず、`firstBin` が飛び、間は `null`。→ タスク 1 のテスト。
3. **PC 音声が切断中・再取得中・引退中に時刻が進む**：無音にならず `null`。→ タスク 3・4 のテスト。
4. **画面の時計の逆行・パネル非表示後の再表示**：区間の履歴は残り、表示範囲内の欠けが埋まる。→ タスク 5 のテスト。
5. **`elapsedMs` が確定済みの終わりより小さい発行**：読み取りは拒否せず、画面は右端より先を描かない。→ タスク 2・5 のテスト。

---

## 担当と順序（オーケストレーション）

- 統合ブランチ `s-kodani/recorder-waveform-saved-audio`（main から作成、設計書と本計画を最初にコミット）。各タスクはここから分岐し、コーディネーターがレビュー後に統合ブランチへマージする。main への PR は最後に1本。
- タスク 1（Rust 合成処理・FFI）→ 完了後にタスク 3（Windows）とタスク 4（macOS、Mac サーバー）を並行。
- タスク 2（読み取り）とタスク 5（画面）は契約（設計書 §2）だけに依存するので、タスク 1 と並行して始める。
- タスク 6（ドキュメント・統合検証・実測・スクリーンショット）は全タスクの統合後。

---

### Task 1: 合成処理で波形区間を集計し FFI で公開する（Rust）

**Files:**
- Create: `crates/mon-core/src/capture/waveform.rs`（区間の集計とリング）
- Modify: `crates/mon-core/src/capture/mod.rs`（`pub mod waveform;`）
- Modify: `crates/mon-core/src/capture/wav.rs`（`LiveMixer` に集計を組み込み、`advance_with_quiet` を追加）
- Modify: `crates/mon-capture-ffi/src/lib.rs`、生成物 `crates/mon-capture-ffi/include/mon_capture.h`（cbindgen で再生成）
- Test: `crates/mon-core/src/capture/waveform.rs` の `#[cfg(test)] mod tests`、`wav.rs` の既存 `mod tests` に追加、`probes/windows-capture/wav_mixer_tests.cpp` に FFI の呼び出し確認を1件

**Interfaces:**
- Produces（Rust）:
  - `pub const WAVEFORM_BIN_FRAMES: u64 = 4000; pub const WAVEFORM_BINS: usize = 120; pub const WAVEFORM_GAP: i16 = -2; pub const WAVEFORM_QUIET: i16 = -1;`
  - `pub struct WaveformSnapshot { pub origin_ns: Option<i64>, pub first_bin: u64, pub microphone: Vec<i16>, pub system: Vec<i16>, pub quiet_through_ns: Option<i64> }`（両 Vec は同じ長さ ≤120、要素は 0..=1000 / -1 / -2）
  - `impl LiveMixer { pub fn advance_with_quiet(&mut self, lane: u32, sequence: u64, through: i64, quiet: bool) -> Result<(), &'static str>; pub fn waveform(&self) -> WaveformSnapshot; }`。既存の `advance` は `advance_with_quiet(.., false)` を呼ぶ。`quiet == true` は `lane == 1` のみ許可（lane 0 は `Err("invalid live WAV barrier")` で既存の不正バリアと同じ扱い）。
- Produces（C ABI、`mon_capture.h`）:
  ```c
  typedef struct MonWaveformSnapshot {
    bool available;          /* 原点が確定していれば true */
    int64_t origin_ns;
    uint64_t first_bin;
    uint32_t count;          /* 0..=120 */
    int16_t microphone[120]; /* 0..=1000, -2=gap */
    int16_t system[120];     /* 0..=1000, -1=quiet, -2=gap */
    bool has_quiet;
    int64_t quiet_through_ns;/* 最新の無音範囲の終わり */
  } MonWaveformSnapshot;
  bool mon_wav_mixer_advance_quiet(struct LiveMixer *value, uint32_t lane, uint64_t sequence, int64_t through_ns, bool quiet);
  bool mon_wav_mixer_waveform(const struct LiveMixer *value, struct MonWaveformSnapshot *out);
  ```
  `mon_wav_mixer_waveform` は `value` か `out` が NULL なら false。成功時は true で、原点未確定なら `available=false, count=0`。

- [ ] **Step 1: 集計の失敗するテストを書く（`waveform.rs`）**

`WaveformBins`（集計器、`pub(crate)`）に対して：
- `frame_values_take_lane_maximum`：区間 0 に mic 値 100.0, -16384.0（coverage mic）を記録→確定後 `microphone[0] == 500`（16384/32768=0.5 → 500）、`system[0] == -2`。
- `tiny_nonzero_rounds_up_and_zero_stays_zero`：値 1.0 → 1（ceil(1/32768*1000)=1）、値 0.0 のみ → 0。
- `quiet_only_for_system_without_coverage`：system の coverage なしで無音範囲内のフレーム→ `system == -1`、同じ区間に system の coverage が1フレームでもあれば値（-1 にしない）、mic は無音範囲でも -2。
- `partial_bin_is_not_published`：3,999 フレームまでなら `count == 0`、4,000 で 1。
- `ring_keeps_latest_120_and_jumps_over_long_omission`：`skip_to(frame)` で 200 区間進めると `count <= 120`、`first_bin == 200 - count`、要素は全て -2。
- `published_values_never_change`：確定後に追加の記録をしても過去の値が同じ。

- [ ] **Step 2: 失敗を確認する**

Run: `cargo test --locked -p mon-core --lib capture::waveform`
Expected: FAIL（`WaveformBins` 未定義でコンパイルエラー）

- [ ] **Step 3: `waveform.rs` に `WaveformBins` を実装する**

API（`pub(crate)`）：`fn record_frame(&mut self, frame: u64, mask: u32, values: [Option<f64>; 2], system_quiet: bool)`、`fn skip_to(&mut self, frame: u64)`（省略範囲：その間の区間はすべて -2 で確定）、`fn snapshot(&self, origin_ns: Option<i64>, quiet_through_ns: Option<i64>) -> WaveformSnapshot`。フレームはつねに増加順で渡される前提で、区間の境界を越えたら前の区間を確定してリング（`VecDeque`、上限 120）に入れる。値は `min(1.0, |v|/32768)` の最大を保持し、確定時に `ceil(peak*1000)` を 0..=1000 にクランプ。

- [ ] **Step 4: テストが通ることを確認する**

Run: `cargo test --locked -p mon-core --lib capture::waveform`
Expected: PASS

- [ ] **Step 5: `LiveMixer` 組み込みの失敗するテストを書く（`wav.rs` の `mod tests`）**

既存テストの録音用 push / drain の作り方に合わせて：
- `waveform_matches_written_coverage`：mic だけの 0.5 秒→両方の 0.5 秒→ PC だけの 0.5 秒を push して drain。`waveform()` の各区間で、WAV に書かれたフレームの coverage（write コールバックの mask）にその入力のビットがある区間は 0 以上、ない区間は -2（PC は無音範囲がなければ -2）。
- `quiet_ranges_mark_system_bins`：PC を `advance_with_quiet(1, seq, t, true)` で 1 秒進め、mic の音声だけを書く→その範囲の `system` は -1、`quiet_through_ns == Some(t)`。`advance(1, ..)`（quiet=false）で進めた範囲は -2。
- `quiet_on_microphone_is_rejected`：`advance_with_quiet(0, .., true)` が Err。
- `omitted_ranges_are_gaps`：`drain_recording` で予算超過の省略を起こす既存テストの状況で、省略範囲の区間が -2、`first_bin` が `capture_frame` 基準で進む。
- `waveform_absent_until_origin`：何も書いていないとき `origin_ns == None` かつ空。
- `waveform_does_not_change_wav_bytes`：既存の代表的な録音テスト1件と同じ入力で、集計追加の前後で write に渡る PCM・mask・omission が同一（既存の期待値の比較で確認）。

- [ ] **Step 6: 失敗を確認する**

Run: `cargo test --locked -p mon-core --lib capture::wav::tests::waveform`
Expected: FAIL（`advance_with_quiet` / `waveform` 未定義）

- [ ] **Step 7: `LiveMixer` に組み込む**

`LiveMixer` に `waveform: WaveformBins` と、PC 音声の無音範囲 `quiet: VecDeque<(i64, i64)>`（ns、`advance_capture` で原点+`capture_frame` より前のものを捨てる）、`quiet_through: Option<i64>` を持たせる。`advance_with_quiet` は既存の検証の後、`quiet` なら `[以前の through, through)` を記録。`emit_to` で書いた各フレームについて `mix_frame` が得た入力ごとの値と mask を `record_frame` に渡す（`mix_frame` の戻り値に入力ごとの値を加える。breakで書かれなかったフレームは記録しない）。無音（mask 0）で書いた無音フレームも `record_frame(frame, 0, [None,None], quiet_at(frame))`。`omit_to` は `skip_to(end)`。PC の無音判定は「そのフレームの時刻が無音範囲に入る」。

- [ ] **Step 8: テストが通ることを確認する**

Run: `cargo test --locked -p mon-core --lib capture::`
Expected: PASS（既存の capture テストも全件）

- [ ] **Step 9: FFI を追加し、ヘッダーを再生成する**

`mon_wav_mixer_advance_quiet` と `mon_wav_mixer_waveform` を既存の `mon_wav_mixer_advance` と同じ形（`catch_unwind`、NULL 検査、エラーは eprintln）で追加。`#[repr(C)] pub struct MonWaveformSnapshot` を定義（Interfaces の C 定義と一致）。`cargo build --locked -p mon-capture-ffi` で `include/mon_capture.h` を再生成しコミットする。`wav_mixer_tests.cpp` に `waveform_snapshot_through_ffi`（push・drain 後に `available` と `count>0`、NULL で false）を追加。

- [ ] **Step 10: 検証**

Run: `cargo test --locked -p mon-core --lib && cargo test --locked -p mon-capture-ffi && cargo check --workspace --locked && cargo fmt --all --check`、`app` で `node --experimental-strip-types --test tests/*.test.ts`。Windows では `probes/windows-capture` の CTest（`wav-mixer`）。
Expected: すべて PASS、ヘッダーに差分なし（再生成済み）

- [ ] **Step 11: Commit**

```bash
git add crates/mon-core/src/capture/waveform.rs crates/mon-core/src/capture/mod.rs crates/mon-core/src/capture/wav.rs crates/mon-capture-ffi probes/windows-capture/wav_mixer_tests.cpp
git commit -m "feat: aggregate recorder waveform bins in the shared live mixer"
```

---

### Task 2: `input-levels.json` schemaVersion 2 の読み取り（Rust, mon-media）

**Files:**
- Modify: `crates/mon-media/src/input_levels.rs`（`Publication`・`InputLevels`・`parse`・`LevelReader`・tests）

**Interfaces:**
- Consumes: 設計書 §2 の形式。
- Produces（Tauri から画面へそのまま serialize される）: `InputLevels { schema_version: 2, owner_id, revision, report_age_ms, microphone: Track, system: Track, waveform: Option<Waveform> }`、`Waveform { bin_ms: u32, elapsed_ms: u64, microphone: WaveformLane, system: WaveformLane }`、`WaveformLane { first_bin: u64, bins: Vec<Option<i16>> }`（すべて `#[serde(deny_unknown_fields, rename_all = "camelCase")]`）。`Track.state` に `"quiet"` を追加。

- [ ] **Step 1: 失敗するテストを書く**

既存の `report()` を schemaVersion 2 と `waveform` 付きに更新し、追加：
- `waveform_v2_is_read_exactly`：`bins: [312, 0, null]`（mic）と `[-1, 840, null]`（system）がそのまま読める。`waveform: null` も読める。
- `quiet_track_is_system_only_with_nulls`：system の `state:"quiet"`（値すべて null）は可、mic の quiet・値のある quiet は拒否。
- `waveform_shape_rejects_invalid`：schemaVersion 1、`binMs != 250`、`bins` 121 個、要素 1001・-2・小数・文字列、mic の -1、両入力の `firstBin + bins.len()` 不一致、`elapsedMs` 負・小数、未知の項目、をそれぞれ拒否。
- `elapsed_below_through_is_accepted`：`elapsedMs` が確定済みの終わりより小さくても受理。
- `bins_never_change_or_go_back_across_revisions`：revision 1→2 で重なる区間の値が変わると拒否、確定済みの終わりが減ると拒否、同じなら受理。
- 既存の `swift_generated_input_levels...`（ignored）は schemaVersion 2 と `waveform: null` を期待する形に更新。

- [ ] **Step 2: 失敗を確認する**

Run: `cargo test --locked -p mon-media --lib input_levels`
Expected: FAIL

- [ ] **Step 3: 実装する**

`parse` で schemaVersion 2 のみ受理し、上の規則を検証。`LevelReader.previous` の比較に、前回の `waveform` との重なり区間の一致と終わりの非減少を加える（新しい revision のとき）。同じ revision の扱いは現状どおり。

- [ ] **Step 4: テストが通ることを確認する**

Run: `cargo test --locked -p mon-media --lib input_levels && cargo check --workspace --locked && cargo fmt --all --check`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add crates/mon-media/src/input_levels.rs
git commit -m "feat: read input level schema v2 with recorder waveform bins"
```

---

### Task 3: Windows 録音ヘルパーの発行（C++）

**Files:**
- Create: `probes/windows-capture/telemetry_writer.h`（非同期の書き出しスレッド）、`probes/windows-capture/telemetry_writer_tests.cpp`
- Create: `probes/windows-capture/waveform_report.h`（スナップショット→JSON と quiet の判定）、`probes/windows-capture/waveform_report_tests.cpp`
- Modify: `probes/windows-capture/live_wav.h`（`LiveWav::advance` に `quiet` 引数、`LiveWav::waveform()`）
- Modify: `probes/windows-capture/capture_session.h:210-237`（advance の quiet、`input-levels.json` の発行先と内容）
- Modify: `probes/windows-capture/product_capture.h`（`#include` の追加のみ）
- Modify: `probes/windows-capture/CMakeLists.txt`（2つのテストを登録）

**Interfaces:**
- Consumes: タスク 1 の `mon_wav_mixer_advance_quiet`、`mon_wav_mixer_waveform`、`MonWaveformSnapshot`。
- Produces:
  - `class TelemetryWriter { public: explicit TelemetryWriter(fs::path output); void publish(std::wstring name, Json value); void finish(); }`：名前ごとに最新値だけを保持し、専用スレッドで `atomic_json(path, value, false)` を書く。`publish` は待たない。書き込みエラーは保持して次回に再試行（録音は止めない）。
  - `void LiveWav::advance(unsigned lane, std::int64_t through, bool quiet = false)`（既存呼び出しは変更なし）、`std::optional<MonWaveformSnapshot> LiveWav::waveform()`（原点未確定なら nullopt）。
  - `Json waveform_json(const MonWaveformSnapshot& s, std::uint64_t now_ns)`（`elapsedMs = max(0, (now_ns - origin_ns) / 1'000'000)`、-2 は `null`）と `Json system_level_with_quiet(Json level, const MonWaveformSnapshot* s, std::uint64_t now_ns)`（設計書 §2 の quiet 条件を満たせば quiet の Track を返す）。

- [ ] **Step 1: 失敗するテストを書く**

- `telemetry_writer_tests.cpp`：`metadata_worker_tests.cpp` と同じく `atomic_json` を差し替え、1回目の書き込みを止めている間に `publish` を 100 回呼んでも 250ms 以内に戻ること、止めを解くと最後の値だけが書かれること、`durable == false` で書かれること。
- `waveform_report_tests.cpp`：-2→`null`、-1 は system のみ出力、`elapsedMs` の計算と負にならないこと、`count == 0` で `{"firstBin":0,"bins":[]}`、quiet 条件（`waiting` か `ageMs > 1000`、かつ `quiet_through_ns >= now_ns - 1e9`）の真偽4通り。

- [ ] **Step 2: 失敗を確認する**

Run: `cmake --build <build> --target mon-windows-telemetry-writer-tests mon-windows-waveform-report-tests && ctest --test-dir <build> -R "telemetry-writer|waveform-report"`
Expected: FAIL（未定義）

- [ ] **Step 3: 実装する**

`telemetry_writer.h` と `waveform_report.h` を Interfaces どおりに作る。`capture_session.h`：
- 216-225 行のループで、idle frontier の分岐を通った（`frontier` が得られた）ときだけ `quiet = index == 1 && lane.started && lane.reader && !lane.retiring_reader && !lane.retirement && lane.binding.state == "connected"` を渡す。それ以外は `quiet=false`。
- 233-235 行の 250ms ごとの発行は `metadata->observe(L"input-levels.json", ...)` をやめ、`TelemetryWriter` に `{"schemaVersion":2, ..., "microphone": mic.level(), "system": system_level_with_quiet(system.level(), snap, now), "waveform": snap ? waveform_json(*snap, now) : nullptr}` を `publish` する（5秒テストは `live_wav` がないので `waveform: null`）。`now` は `qpc()*100`（合成処理の ns と同じ時計）。
- 録音終了時、`metadata->finish()` の前に `TelemetryWriter::finish()`。

- [ ] **Step 4: テストが通ることを確認する**

Run: CTest 全件（`ctest --test-dir <build>`）と、合成録音のシナリオ（`docs/guides/testing.md` の Windows 録音ヘルパーの手順）で `input-levels.json` が schemaVersion 2 になり、`waveform.system.bins` に音声区間があること。
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add probes/windows-capture
git commit -m "feat: publish recorder waveform bins from the Windows capture helper"
```

---

### Task 4: macOS 録音ヘルパーの発行（Swift、Mac サーバー）

**Files:**
- Create: `probes/macos-capture/Sources/MONMacOSCapture/WaveformReport.swift`
- Modify: `probes/macos-capture/Sources/MONMacOSCapture/LiveWavSession.swift`（`observeUnreceived` に `quiet`、スナップショットのキャッシュ）
- Modify: `probes/macos-capture/Sources/MONMacOSCapture/RawRecordingSegments.swift:389-415`（`observeUnreceived(at:quiet:)`）
- Modify: `probes/macos-capture/Sources/MONMacOSCapture/SystemAudioRecorder.swift:551-578`、`MicrophoneRecorder.swift:200-222`（quiet の受け渡し）
- Modify: `probes/macos-capture/Sources/MONMacOSCapture/InputLevels.swift`（schemaVersion 2、`waveform`、quiet）
- Modify: `probes/macos-capture/Sources/MONMacOSCapture/CaptureTelemetryPublisher.swift`、`CaptureSession.swift`（スナップショットの受け渡し）
- Test: `probes/macos-capture/Tests/MONMacOSCaptureTests/InputLevelTests.swift`、`LiveWavSessionTests.swift`、`UnreceivedSystemAudioTests.swift`

**Interfaces:**
- Consumes: タスク 1 の C ABI。
- Produces:
  - `LiveWavSession.observeUnreceived(lane: String, through: Int64, quiet: Bool) throws`（`quiet` は `lane == "system"` のときだけ `mon_wav_mixer_advance_quiet` に渡す。他の advance 呼び出しは変更なし）
  - `LiveWavSession.waveformSnapshot() -> MonWaveformSnapshot?`：DSP キューで drain した直後に写し取ったキャッシュを `NSLock` で返す（DSP キューを待たない）。
  - `struct WaveformReport: Encodable { let binMs = 250; let elapsedMs: Int64; let microphone: WaveformLane; let system: WaveformLane }`、`struct WaveformLane: Encodable { let firstBin: UInt64; let bins: [Int?] }`、`static func make(_ s: MonWaveformSnapshot, nowNanoseconds: Int64) -> WaveformReport?`
  - `InputLevelTrack.quiet`（state `"quiet"`、値 nil）と `static func system(_ track: InputLevelTrack, snapshot: MonWaveformSnapshot?, nowNanoseconds: Int64) -> InputLevelTrack`（Windows と同じ quiet 条件）。
  - `InputLevelReport` は `schemaVersion = 2` と `waveform: WaveformReport?`（nil は JSON の `null` として必ず出す）。

- [ ] **Step 1: 失敗するテストを書く**

- `InputLevelTests`：schemaVersion 2 で `waveform` が `null` のとき鍵が存在すること、-2→`null`、system だけ -1、quiet 条件の4通り、5秒テスト相当（スナップショットなし）で quiet にならないこと。`testSwiftLevelPublicationAndManifestExclusion` を schemaVersion 2 に更新。
- `LiveWavSessionTests`：`observeUnreceived(lane:"system", ..., quiet:true)` 後の書き出しでスナップショットの system 区間が -1、`quiet:false` では -2、`lane:"microphone"` で quiet:true を渡しても -1 にならない。
- `UnreceivedSystemAudioTests`：ストリームがない（`source == nil`）か再取得中は quiet=false で渡ること。

- [ ] **Step 2: 失敗を確認する（Mac）**

Run: `swift test --package-path probes/macos-capture --filter "InputLevelTests|LiveWavSessionTests|UnreceivedSystemAudioTests"`
Expected: FAIL

- [ ] **Step 3: 実装する**

`SystemAudioRecorder.observeUnreceived` は観測を実行する時点で `quiet = source != nil && self.recovery?.status.state == "connected"` を求め、`rawSegments?.observeUnreceived(at: now, quiet: quiet)` に渡す。`MicrophoneRecorder` は `quiet: false`。`RawRecordingSegments` はそのまま `wavSession.observeUnreceived(lane:through:quiet:)` へ。発行は `CaptureTelemetryPublisher.publish()` で `liveWav?.waveformSnapshot()` と `PCMInputLevel.nowNanoseconds()`（合成処理と同じ時計）を使う。

- [ ] **Step 4: テストが通ることを確認する（Mac）**

Run: `swift test --package-path probes/macos-capture` と `make check-input-levels`（タスク 2 が統合ブランチに入っていること）
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add probes/macos-capture
git commit -m "feat: publish recorder waveform bins from the macOS capture helper"
```

---

### Task 5: 画面（TypeScript/React）

**Files:**
- Modify: `app/src/input-level-state.ts`（v2 の検証、`quiet`、波形と録音時刻の推定）
- Modify: `app/src/input-level-poller.ts`（`LevelDisplay` に波形）
- Modify: `app/src/input-levels.tsx`（`InputLevelMeter` の quiet、初期値）
- Rewrite: `app/src/recorder-waveform-state.ts`（区間番号の履歴）
- Modify: `app/src/recorder-inputs.tsx`（描画・接続条件の撤去・ツールチップ）
- Test: `app/tests/input-level-state.test.ts`、`app/tests/input-level-poller.test.ts`、`app/tests/recorder-waveform-state.test.ts`（作り直し）、`app/tests/recorder-waveform-browser-check.js`、`app/tests/input-level-browser-check.js`

**Interfaces:**
- Consumes: タスク 2 の JSON（camelCase）。
- Produces:
  - `LevelTrack` に `{state:"quiet";windowFrames:null;ageMs:null;rms:null;peak:null}`、`VisibleLevel` に `{state:"quiet"}`。
  - `type WaveformLane={firstBin:number;bins:readonly (number|null)[]}`、`type WaveformView={headMs:number;microphone:WaveformLane;system:WaveformLane}`。`InputLevelSession.read(now)` の戻り値に `waveform:WaveformView|null` を加える（`headMs = elapsedMs + 既存の age 計算`）。`LevelDisplay` に `waveform:WaveformView|null`。
  - `recorder-waveform-state.ts`：`export const waveformBars=64, waveformBinMs=250, waveformDisplayDelayMs=1000; export type WaveformSlot=number|"quiet"|null; export class RecorderWaveformHistory{ merge(lane:WaveformLane):void; slots(headMs:number):readonly WaveformSlot[]; }`。`slots` は右端の区間 `last = floor((headMs - waveformDisplayDelayMs)/250) - 1` から左へ 64 個（右端より新しい区間は出さない、`last < 0` なら空配列）。値は `bins` の整数 /1000、-1 は `"quiet"`、`null`・未着は `null`。同じ番号への2回目以降の値は無視する（最初の値を保つ。不一致は読み取り側が拒否し、既存の内部ログに記録される）。保持は直近 120 区間。

- [ ] **Step 1: 失敗するテストを書く**

- `input-level-state.test.ts`：v2 の受理、v1 の拒否、mic の quiet 拒否、`headMs` が受信後の経過で増えること、`waveform:null` の受理。
- `recorder-waveform-state.test.ts`（作り直し）：
  - `merge_places_bins_by_index_and_fills_late_gaps`：区間 10〜12 を受け取った後に 8〜9 を受け取ると、両方が正しい位置に出る。
  - `right_edge_lags_by_display_delay`：`headMs = 13*250 + 1000` で右端が区間 12、`headMs` がそれ未満なら区間 12 は出ない。
  - `bins_beyond_head_are_hidden`：`elapsedMs` より先の区間を受け取っても右端より先は出ない。
  - `quiet_and_gap_are_distinct`：-1→`"quiet"`、null→`null`、0→0。
  - `first_value_wins`：同じ番号に別の値を merge しても最初の値。
  - `clock_reset_keeps_history`：新しい `headMs` の系列（小さい値）で `slots` を呼んでも、`merge` 済みの区間は失われない（逆行時の作り直しは呼び出し側の責務）。
  - `empty_until_origin`：`waveform:null` のあいだ空。
- `input-level-poller.test.ts`：`LevelDisplay.waveform` が渡り、読み取り失敗のあいだ `null` になり、回復後の発行で欠けが埋まること。
- `recorder-waveform-browser-check.js`：PC 音声の再生なし（`-1`）が平らな最小の棒、`null` が空白、接続状態が古く（stale）ても棒が残ること、ツールチップ「無音」。
- `input-level-browser-check.js`：`quiet` で「入力: 無音」。

- [ ] **Step 2: 失敗を確認する**

Run（`app` で）: `node --experimental-strip-types --test tests/input-level-state.test.ts tests/input-level-poller.test.ts tests/recorder-waveform-state.test.ts`
Expected: FAIL

- [ ] **Step 3: 実装する**

`recorder-inputs.tsx` の `Waveform` は `history.merge(lane)` を発行ごとに呼び、100ms の paint ごとに `history.slots(waveform.headMs)` を描く。描画の座標と平方根の拡大は現状のまま、`"quiet"` は振幅 0 の棒、`null` は描かない。`connected` を描画条件から外す（丸印は `RecordingInputStatus` のまま）。ツールチップ：右端の値が数値>0→「入力中」、0 か `"quiet"`→「無音」、それ以外は従来の `level.state` の文言。`InputLevelMeter` は `quiet` で「入力: 無音」。`useRecordingLevels` の初期値は `waveform:null`。

- [ ] **Step 4: テストが通ることを確認する**

Run（`app` で）: `node --experimental-strip-types --test tests/*.test.ts`、型検査（`npm run typecheck` 相当、`package.json` の script を使う）、ブラウザー検査 `node tests/browser-suites.mjs`（recorder-waveform と input-levels）。
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add app/src app/tests
git commit -m "feat: draw recorder waveform from saved-audio bins with backfill"
```

---

### Task 6: 統合・ドキュメント・実機確認・スクリーンショット

**Files:**
- Modify: `docs/spec/recording.md:108`（波形の段落を設計書 §1・§5 に合わせて書き換え、`quiet` を説明）
- Check: `docs/diagrams/recording-flow.html`（波形・音量値は図示されていない。共通ミキサーの記述が変わらないことを確認し、更新不要なら PR の「ドキュメント」欄に理由を書く）
- Modify（必要なら）: `app/src/recorder-waveform-state.ts` の `waveformDisplayDelayMs`

- [ ] **Step 1: 統合ブランチで全体の検証**

Run: `cargo test --locked -p mon-core -p mon-capture-ffi -p mon-media`、`cargo check --workspace --locked`、`cargo fmt --all --check`、`app` の Node テスト全件・型検査・ブラウザー検査、Windows の CTest 全件、Mac で `swift test --package-path probes/macos-capture` と `make check-input-levels`、`make check-docs`、Mac で `cargo test -p mon-desktop --lib --no-run`。
Expected: すべて PASS

- [ ] **Step 2: 両 OS の実機で確認・実測**

アプリを録音状態にし、(a) PC で再生→停止して PC 音声の波形が平らな最小の棒になる、(b) マイクに短く声を出して棒が出る、(c) 音が流れているときと再生を止めた直後に、右端が欠けずに追いつく最小の表示遅延を測る。測定値で `waveformDisplayDelayMs` を決める（両 OS 同じ値、上限 1,500ms）。結果を PR 本文に書く。

- [ ] **Step 3: 変更前後のスクリーンショット**

main と統合ブランチで、ミニパネル（音声あり／PC 再生なし）とメイン画面の音量表示（PC 再生なし）を Windows・macOS で撮り、`output/recorder-waveform/screenshots/` に置いてユーザーに見せ、許可を得る。許可前にマージしない。

- [ ] **Step 4: 仕様書を更新して Commit**

```bash
git add docs/spec/recording.md app/src/recorder-waveform-state.ts
git commit -m "docs: describe recorder waveform bins and quiet PC audio"
```

- [ ] **Step 5: PR を作成する**

`.agents/skills/github-pr-workflow/SKILL.md` に従い、リポジトリの PR テンプレートで日本語の本文を書く（実測結果、スクリーンショットの許可、録音データフロー図を更新しない理由）。`output/recorder-waveform/` の不要物を削除する。
