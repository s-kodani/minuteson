---
type: "Specification"
title: "アプリの構成と処理境界"
description: "React・Tauri・Rust共通処理・ネイティブヘルパーとIPC契約の構成。"
tags: ["architecture", "ipc", "native"]
status: "stable"
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/Cargo.toml"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/app/src-tauri/build.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/app/src-tauri/src/lib.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/app/src-tauri/Cargo.toml"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/crates/mon-capture-ffi/src/lib.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/probes/windows-capture/CMakeLists.txt"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/probes/macos-capture/Package.swift"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/app/scripts/gen-contracts.mjs"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/docs/verification/cross-platform-refactor-implementation-2026-10-29.md"
---

# アプリの構成と処理境界

## 構成

アプリ側が操作受付・ジョブ・保存を管理し、録音と推論は別プロセスのヘルパーへ委ねます。矢印は主な呼出しとデータの受渡しを表します。

```mermaid
flowchart TB
    subgraph desktop["アプリ側"]
        ui["React / TypeScript<br/>メイン画面・録音パネル・補助画面"]
        ipc["Tauri IPC<br/>役割別の許可・入力検証・起動状態の検査"]
        app["Rust本体<br/>録音制御・ジョブ・編集・モデル管理・復旧"]
        ui <-->|"型付き要求・状態・結果"| ipc
        ipc <--> app
    end

    subgraph helpers["ネイティブヘルパー・ワーカー（別プロセス）"]
        capture["録音ヘルパー<br/>macOS: Swift / Windows: C++"]
        inference["推論・話者分離・話者特徴量抽出<br/>sherpa-onnx / NeMo-Speech.cpp / llama.cpp"]
    end

    subgraph local["ローカルデータ"]
        db[("SQLite<br/>会議・解析・編集・処理履歴")]
        audio["管理音声・作業領域<br/>単一WAV・確定記録・時計<br/>旧音声の移行"]
        models["AIモデル・推論ランタイム"]
        logs["内部ログ"]
    end

    app -->|"起動・停止・所有管理"| capture
    capture -->|"状態・manifest"| app
    capture -->|"取得音声・時計"| audio
    app -->|"要求・取消・所有管理"| inference
    inference -->|"進捗・推論結果"| app
    app <-->|"保存・読取り"| db
    app <-->|"確定・検証・再生・復旧"| audio
    app <-->|"取得・照合・配置"| models
    models -->|"検証した資材を使用"| inference
    app -->|"診断を記録"| logs
```

| 領域 | 役割 |
| --- | --- |
| `app/src` | React／TypeScriptの画面、編集状態、通知、生成IPCの利用 |
| `app/src-tauri` | Tauri本体、永続化、ジョブ、操作受付、モデル管理、OS連携 |
| `crates/mon-core` | OSに依存しない録音ミックス・WAV形式・確定記録と、モデル・メディア等の共通判定 |
| `crates/mon-native` | OS別のファイル・プロセス・転送などのネイティブ境界 |
| `crates/mon-contracts` | 共通の構造型・契約 |
| `crates/mon-capture-ffi` | 録音のFFI連携 |
| `probes` | Swift／C++の音声取得、推論ワーカー、話者分離と声の特徴量のヘルパー |
| `tools` | 資材準備、契約生成、配布、テスト・評価ツール |

Rust workspaceと`Cargo.lock`をルートで共有します。録音・解析・データ操作の成功判定はネイティブ側で行い、画面だけで保存済みと推測しません。

録音ヘルパー内では、取得、正規化・時刻整列・合成、同期保存を分離します。Swift／C++の取得処理は接続世代・連番とPCMを順序付きで渡し、共通Rustミキサーが単一の16 kHz・モノラル・PCM16 WAVを作ります。保存ワーカーの同期・読戻し・確定記録公開は取得コールバックを待たせません。アプリ本体はヘルパー終了後に同じWAVと証拠を検証してDBへ登録し、停止後に全体を再ミックスしません。

Windows・macOS固有の取得と時計補正、同じRustを使う変換・合成、OS別の保存I/Oは[録音データフロー設計図](recording.md#図の共通部分とosごとの差)にまとめています。[編集用draw.io](../diagrams/current-recording.drawio)は両OSと共通部分を含む1ページです。

録音manifestはversion 5、取り込みmanifestはversion 4を使い、録音FFIは既存ABI 1への関数追加で共有します。旧CAF・FLACの未完了処理は専用の救出入口へ隔離し、新規録音・取り込みの保存経路へ中間音声を増やしません。互換性の方向と保持条件は[保存仕様](storage.md#107との互換性)、判断理由は[ADR 0014](../adr/0014-direct-wav-recording.md)を参照してください。

## 処理の流れ

```mermaid
flowchart TB
    recording["マイク・PC音声の録音"] --> saved["所有・時刻・保存の確定"]
    imported["音声ファイルの取り込み"] --> saved

    subgraph automatic["保存後の自動解析"]
        wave["会議全体の共通WAV"]
        asr["文字起こし"]
        diarization["話者分離・発言への割当て"]
        publish["発言一覧へ直接保存<br/>後続処理の意図も原子的に記録"]
        followup["話者補完・登録した声との照合"]
        wave --> asr --> diarization --> publish --> followup
    end

    saved --> wave
    followup --> edit["音声を再生し、本文・話者を修正"]
    edit -->|"利用者が生成を実行"| generate["議事録の分割生成・統合"]
    generate --> markdown["Markdownを保存・プレビュー"]
    markdown --> manual["テキスト編集・保存・出力"]
```

各処理は開始時の固定入力と操作IDを持ち、取消・異常終了・再開・公開時の編集競合を検査します。文字起こしやモデル設定の変更だけでは議事録を自動生成せず、明示的な再生成では置換を確認します。

## 共通処理とコード生成

実線はライブラリの依存先、点線はビルド時のコード生成を表します。録音ヘルパーはC ABIを通じてRustの共通判定を使い、Tauri本体と判定を共有します。

```mermaid
flowchart TB
    desktop["Tauri本体<br/>mon-desktop"] --> core["mon-core<br/>OS共通の判定・処理"]
    desktop --> native["mon-native<br/>OS別のファイル・プロセス・転送"]
    desktop --> contracts["mon-contracts<br/>共通構造型・契約"]
    core --> contracts

    mac["macOS録音ヘルパー<br/>Swift"] --> ffi["mon-capture-ffi<br/>C ABI・静的ライブラリ"]
    windows["Windows録音ヘルパー<br/>C++"] --> ffi
    ffi --> core

    contracts -.->|"スキーマを書き出す"| generator["generate:contracts<br/>TypeScript型・バリデーター生成"]
    generator -.-> generated["app/src/generated<br/>画面で使うIPC契約"]
```

## IPCとウィンドウ

IPC型・バリデーターは契約定義から生成します。`npm --prefix app run generate:contracts`で生成し、`check:contracts`で整合性を確認します。コマンドと各ウィンドウの許可は[コマンド登録](../../app/src-tauri/command_registry.json)と[Tauri capabilities](../../app/src-tauri/capabilities/)を参照します。

コマンド登録は、各コマンドの分類も持ちます。`access`は保存データを変えない読み取り（`read`）か、書き込み（`write`）かです。読み取りは失敗しても再試行でき、保存先の確認が必要な閲覧のみの間も受け付けます。保存先が使えないと失敗する読み取りは`whileReadOnly: false`、保存データを変えず閲覧のみでも必要な操作は`whileReadOnly: true`にします。`duringReset`と`duringSalvage`は、データの初期化中と復元中にも受け付けるコマンドです。`tools/mon_contracts.py`が分類の表を生成し、分類のないコマンドを拒みます。呼び出せる画面は`roles`だけで決め、コマンドの本体では画面を確認しません。DBやファイルを扱う本体は`app/src-tauri/src/command.rs`の`blocking`で画面を止めないスレッドに渡します。`async`でないコマンドは画面のスレッドで動くため、登録簿の`mainThread`に理由を書きます。理由がないと生成器が拒みます。

メイン、録音パネル、録音終了の確認ウィンドウは別の役割と許可を持ちます。WebViewへ汎用シェル・任意ファイル操作を公開しません。起動時の案内時は通常の画面と操作を開始せず、診断の読取り・終了・再起動と、専用の受付条件を満たす明示的な初期化操作を提供します。画面ごとの関係は[画面構成と遷移](screens.md)、保存データの関連は[ER図](data-model.md)を参照してください。

## 画面の状態の読み直し

画面はRustの状態を定期的には読まず、変化を知らせるイベントを受けて読み直します。イベントは状態を確定した後に送り、本文を持たないものは「読み直す合図」として扱います。ウィンドウへ戻ったときにも読み直します。イベントの登録か読み取りに失敗している間だけ、成功するまで次の間隔で確認します。

| 読み直す対象 | 主なイベント | 正常時の定期確認 | 失敗時の間隔 |
|---|---|---|---|
| 録音操作の通知 | `recorder-operation-notices-changed` | なし | 1秒 |
| 録音の保存・回復 | `recording-recovery-changed` | なし | 1秒 |
| データ操作と受付可否・保存先の書込可否 | `data-operation-changed`、`data-state-changed`、録音と取り込みの状態の切り替わり | なし | 1秒 |
| 表示設定 | `ui-preferences-changed` | なし | 2.5秒 |
| 解析の準備状況 | `analysis-preparation-changed` | なし | 1秒 |
| 解析ジョブの通知 | `analysis-job-changed`、`analysis-records-changed`など | 30秒 | 3秒 |
| 解析結果の反映 | `analysis-flow-changed`、`analysis-records-changed`など | 30秒 | 3秒 |
| 会議の詳細（解析の状態、議事録の画面） | `analysis-flow-changed`、`analysis-job-changed`、`analysis-records-changed`、`analysis-version-changed`など | なし | 3秒 |
| 録音の状態 | `session-changed` | 30秒 | 1秒 |
| 音声の取り込み | `audio-import-changed`（状態そのものを送る） | なし | 1秒 |
| 録音前の5秒テスト | なし（この画面の操作でだけ始まる） | なし | 0.5秒 |

解析ジョブの通知の合図は、同じ処理の変化が2つのイベントで続けて届くため、250msの間に届いた分をまとめて1回読みます。

解析ジョブの通知は保存結果を確認できないものが残る間、解析結果の反映は反映を終えられなかった結果が残る間も、失敗時の間隔で確認します。データ操作の状態は、削除の確認・実行の要求が受け付けられたか分からない間も、失敗時の間隔で読み直します。読み直すだけで、要求は自動で送り直しません。解析結果の反映を確認画面や操作の禁止中に見送った場合は、閉じたとき・禁止が解けたときにすぐ読み直します。会議の詳細は、完了した結果を文字起こし欄が操作中で反映できない間も、失敗時の間隔で確認します。

処理の進み具合（完了した量）だけの変化は、読み直す合図ではなく、`analysis-job-progress` で処理の内容を送ります。画面はその中身で表示を更新し、読み直しません。状態などほかの変化は `analysis-job-changed` で知らせます。処理の区切りの保存は表の変更でもあるため、そのときは `analysis-records-changed` で読み直します。

バックアップ・復元・削除の進み具合だけの変化も、`data-operation-changed` の中身で処理の一覧の同じ行を更新し、読み直しません。手元の一覧にないバックアップ・復元が届いたときと、状態が変わったときは読み直します。

音声の取り込みは、選択・開始・取消の呼び出しが失敗したとき（応答が失われた場合を含む）にも読み直します。録音前の5秒テストはイベントを使わず、起動時とウィンドウへ戻ったときに読みます。接続を確認できない間、開始の受付を確認している間、テストの進行中と、一時音声の後片付けが残る間だけ、0.5秒間隔で確認します。

## ネイティブプロセス

録音・推論ヘルパーは同梱パスと必要な資材を検証して起動します。Windowsの推論などはJob Objectで所有し、取消・親終了時に配下の終了を管理します。macOSでも所有する子の停止・確定を待ちます。モデルから得た任意のコマンドをシェルで実行しません。

通常版とQA版は起動識別子・保存設定を分離します。同一版を再度起動した場合は既存のメイン画面を表示し、後発プロセスは終了します。アプリ・ヘルパー・ランタイムは同じソースから揃えて構築します。

設計の理由は[ADR](../adr/index.md)、変更時の確認は[テスト運用](../guides/testing.md)を参照してください。
