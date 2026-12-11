---
type: "ADR"
title: "ADR 0019 Nemotron の話者分離を専用ヘルパーで実行する"
description: "話者分離に Nemotron 3 Diarization を追加して【おすすめ】にし、NeMo-Speech.cpp の C API を別プロセスのヘルパーから呼ぶ。GPU が失敗したら CPU でやり直す。"
tags: ["analysis", "speaker", "models", "runtime", "licenses"]
status: "stable"
sources:
  - resource: "https://github.com/NVIDIA/NeMo-Speech.cpp/tree/v0.3.1"
  - resource: "https://huggingface.co/nvidia/Nemotron-3-Diarization/tree/f667ed73aee57d40cc39428eb768b4fd87a0a29e"
  - resource: "https://github.com/s-kodani/minuteson/blob/14f555bcca84fec448cfde453ad198b6b28ebf9b/crates/mon-processing/src/diarization/sherpa.rs"
---

# ADR 0019 Nemotron の話者分離を専用ヘルパーで実行する

2026-12-10 の [Issue #380](https://github.com/s-kodani/minuteson/issues/380) で、話者分離の選択肢に「Nemotron 3 Diarization」を追加し、【おすすめ】にすることにしました。

## 背景

それまでのおすすめの Pyannote int8 + TitaNet small は CPU で実行し、60分の会議で約4分かかります。[比較](https://github.com/s-kodani/minuteson/issues/379)では、NVIDIA の Nemotron 3 Diarization を NeMo-Speech.cpp v0.3.1 の `v3-offline` 設定と GPU で実行すると、大幅に短くなりました。このモデルは話者数を指定できず、最大8人を自分で判定し、声の特徴量を出しません。

## 決定

- **話者分離の枠は変えない**：エンジンの区分は `sherpa-onnx` のままにし、モデル定義の任意の `backend`（`nemo-speech-diarization`）で実行方法を切り替えます。`backend` がない設定・固定ジョブ・定義は保存内容とハッシュが以前と同じです。
- **できることはバックエンドの定義が持つ**：指定できる話者数の上限、検出できる話者数の上限、自動の話者統合を使うかを、Rust の1か所で定義します。画面は `get_diarization_backends` の値に従い、モデル名で分岐しません。
- **声の特徴量は今の仕組み**：同じ構成に TitaNet small と sherpa-onnx の C API を含め、声の登録・照合・話者補完は変えません。
- **C API を呼ぶ専用ヘルパー**：`mon-diarization-helper` を別プロセスで起動し、NeMo-Speech.cpp の C API（`nemo_speech/diar.h`）を読み込みます。出力は CLI の `diarize --preset v3-offline --format rttm` と同じ形式で、解析した位置を進捗として返します。取消・制限時間・ログの上限は子プロセスの終了で守ります。
- **GPU が失敗したら CPU で1回**：GPU（Windows は Vulkan、macOS は Metal）で実行したプロセスが失敗した場合は、理由を問わず CPU で1回だけやり直します。取消・制限時間・ログの上限・出力の検証の失敗ではやり直しません。実際に使った方式と切り替えの有無を解析の記録に残します。やり直しの進捗は、GPU が進んだ値から100%までの範囲へ割り当て、表示が戻らないようにします。
- **配布**：Windows は他のエンジンと同じく、固定した公式アーカイブから必要な DLL だけを取り出してアプリに同梱し、リリースで署名します（Microsoft の VC++ ランタイムは元の署名のまま）。macOS はモデルの準備で公式アーカイブを取得します。ヘルパーは両 OS でアプリに同梱します。モデルは両 OS ともモデルの準備で取得します。
- **利用条件**：NeMo-Speech.cpp の LICENSE・NOTICE・第三者通知と、モデルの OpenMDW-1.1 の全文・モデルカードを同梱します。
- **既存の利用者**：使用中のモデル、保存済みの設定、過去の会議、開始済みのジョブは変えません。

## 理由

公式の CLI は進捗を出さないため、完了まで画面の割合が進みません。また Windows の CLI は、システムの文字コードにない文字を含むパスで失敗します。C API ではどちらも起きず、上流のバイナリーを書き換える必要もありません。呼び出しを別プロセスにすると、GPU のドライバーの異常で終了するのはヘルパーだけになり、取消などは既存の子プロセスの管理を使えます。常駐ワーカーへ組み込む案は、モデルの読込が短く常駐の利点がないため採りません。

GPU の失敗の理由はドライバーやメモリによって変わり、エラーの文言は固定された仕様ではないため、文言で切り替えを判定しません。入力が原因の失敗は CPU でも失敗し、そのエラーを表示します。

## 影響

- ヘルパーは C の構造体の形に依存します。NeMo-Speech.cpp の版を上げるときは、構造体の定義と、CLI との出力の一致を実モデルで確認します。
- Windows の配布物に NeMo-Speech.cpp の DLL（Vulkan を含む）とヘルパーが増えます。
- このモデルでは話者数の指定と自動の話者統合を使えません。「話者分離のCPU使用量」は声の特徴量の抽出に使い、話者の区間分けには使いません。
- モデルの準備の動作確認は CPU で行います。GPU の動作は確認しません。

## 参照元

- [AIモデルの導入と実行](../spec/models.md#nemotron-3-diarization)
- [文字起こしと話者の編集](../spec/analysis.md#話者分離の実行)
- [話者分離ヘルパー](../../probes/diarization-helper/README.md)
