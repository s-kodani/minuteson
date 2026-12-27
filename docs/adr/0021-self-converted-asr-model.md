---
type: "ADR"
title: "ADR 0021 自分で変換した文字起こしモデルを配布する"
description: "Haas-ja-v1.5 を sherpa-onnx で動く ONNX（INT8）へ変換し、このリポジトリのモデル用の Release から配布する。"
tags: ["models", "transcription", "distribution"]
status: "stable"
sources:
  - resource: "https://huggingface.co/third-intelligence/Haas-ja-v1.5/tree/47249ad0723ee1c8863f5c992325f7e83c69c6d0"
  - resource: "https://github.com/third-intelligence/Haas-ASR/tree/e8764a8b01a3db66b1260eb43b424c3a3536828a"
---

# ADR 0021 自分で変換した文字起こしモデルを配布する

2026-12-27 に、日本語の文字起こしモデルとして Haas-ja-v1.5 の8ビット版を追加することにしました。これまでのモデルは、公開元か変換した第三者が配布するファイルをそのまま取得していました。

## 背景

Haas-ja-v1.5 は、公開データの比較で ReazonSpeech と SenseVoice の約半分の誤り率でした（[比較の記録](../../.agents/skills/local-ai-integration/references/asr-model-comparison.md)）。公式が配布する ONNX は専用の実行プログラムを前提にしていて、アプリの sherpa-onnx では動きません。

## 決定

- **自分で変換する**：公式モデルを `tools/mon_haas_onnx.py` で ONNX へ変換し、エンコーダーを8ビットに量子化します。入力の版とライブラリの版はスクリプトに固定して書きます。同じ手順で同じバイト列になることを確認しています。
- **実行エンジンは変えない**：sherpa-onnx 1.13.8 と既存の常駐ワーカーを使います。バックエンド `sherpa-onnx-nemo-transducer` を足し、違い（特徴量の次元、無音を足さないこと、バイト単位の文字）はワーカーの中に閉じます。
- **このリポジトリの Release から配布する**：アプリの版とは別のタグ（`model-haas-ja-v1.5-int8`）のプレリリースに置きます。最新の Release にはならず、アプリの更新確認と Store への送信の対象になりません。
- **公開したファイルは差し替えない**：作り直すときは新しいタグで公開します。アプリは容量と SHA-256 で照合します。
- **変更を明示する**：Apache-2.0 に従い、ライセンス本文と、変換と量子化の内容を記した通知をモデルと一緒に配置し（Release にも両方を置く）、公式のモデルカードとともにクレジットに表示します。

## 理由

公式の実行プログラムを同梱すると、推論の部品がもう1つ増え、脆弱性の対応と両 OS のビルドの対象が広がります。モデルを変換すれば、確認済みの実行環境をそのまま使えます。第三者の変換版もありますが、x64 での処理が遅く、配布が続くかを管理できません。

## 影響

モデルの配布元の維持と、変換の誤りへの対応は、このリポジトリの責任になります。sherpa-onnx を更新するときは、このモデルの読み込みと認識結果も確かめます。Release を削除すると、新しくモデルを導入できなくなります（導入済みのモデルは使えます）。

## 参照元

- [AIモデルの導入と実行](../spec/models.md#haas-ja-v15)
- [ADR 0011 モデル利用条件の確認とStore成果物の出自検証](0011-oss-model-disclosure.md)
