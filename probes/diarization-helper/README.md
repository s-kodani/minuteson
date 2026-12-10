# 話者分離ヘルパー

保存済み16kHzモノラルPCM16 WAVの全体を、NeMo-Speech.cpp 0.3.1のC API（`nemo_speech/diar.h`）で話者区間に分けるmacOS・Windows向けのヘルパー。録音・ネットワーク・DB操作は行わない。ネイティブ推論をMONのUIプロセスから分離する。

CLI（`nemo-speech diarize`）ではなくC APIを使う理由は[ADR 0019](../../docs/adr/0019-nemotron-diarization-helper.md)に書いてある。製品側は[話者解析と編集](../../docs/spec/analysis.md)へ接続する。

## ビルドと録音しない検査

リポジトリのルートから実行する。

```sh
make check-diarization-helper
sh probes/diarization-helper/build.sh --out-dir /absolute/owned/output/directory  # macOS
```

`build.sh` は標準ライブラリだけのRust実行ファイルを作り、アドホック署名を検査する。`app/build-macos.sh` も `.build/mon-diarization-helper` を作る。Windows版は `tools/mon_windows_runtime.py` が作り、サイズとSHA-256を `diarization-index.json` に固定する。

`make check-diarization-helper`（macOS、WindowsはGit Bash）は専用の一時ディレクトリへヘルパーと模擬C APIライブラリを作り、引数・WAV・RTTM・進捗の形と、C APIへ渡す設定値（presetのままを示す値を含む）を検査して生成物を回収する。モデル・GPU・ネットワークは使わない。実モデルの検査は `crates/mon-processing/src/diarization/nemo/tests.rs` の `real_nemo_speech_diarizes_a_complete_wav`（ignored）で行う。

## 固定入力と出力

呼び出しは次の五組の名前付き引数だけを受け付ける。

```text
--protocol-version 1
--library /canonical/absolute/libnemo_speech_asr_c.2.dylib
--model /canonical/absolute/diarization.gguf
--wave /canonical/absolute/track.wav
--device gpu
```

`--device` は `gpu`（macOSはMetal、WindowsはVulkan）か `cpu`。presetは `v3-offline` に固定し、区切り幅などの他の値はpresetのままにする。後処理もライブラリの既定値を使うので、結果は `nemo-speech diarize --preset v3-offline --format rttm` と同じになる。

標準出力は成功時にRTTMだけを出す（発話がなければ空）。話者は `speaker_1` からの番号になる。標準エラー出力は、解析が進むたびに `progress 12.50%` の行を出す。値は戻らない。失敗した場合は `speaker diarization failed: 理由` を出して終了コード1となる。

製品側はヘルパー・ライブラリ・モデル・WAVのSHA-256を実行前後で照合し、子プロセスの環境を空にして、取消・制限時間超過・ログ上限でkillとwaitを行う。GPUでの実行が失敗した場合は、同じ入力を `--device cpu` で一度だけやり直す。
