# 設計判断

採用する方針と理由、保守時に守る境界。

- [ADR 0001 ローカル処理とOS別連携](0001-local-native.md) — 会議の解析をPC内で行い、音声取得と実行環境をOS別に実装する。
- [ADR 0002 共通Rust処理と生成IPC契約](0002-shared-core-ipc.md) — 共通判定・ネイティブ境界・構造型を分離し、IPCとウィンドウ権限を照合する。
- [ADR 0003 保存資産の所有と復旧](0003-storage-recovery.md) — SQLiteと管理音声を所有・内容・操作IDで照合し、不明な状態を保持する。
- [ADR 0004 全体モデル設定と実行条件固定](0004-global-models.md) — モデル選択を全体設定へ集約し、開始済み処理の資材と条件を固定する。
- [ADR 0005 解析結果の直接保存と編集保護](0005-direct-results-edit-protection.md) — 結果を発言一覧へ直接保存し、明示再生成時の競合と後続処理を管理する。
- [ADR 0006 Markdownを議事録の正本とする](0006-markdown-minutes.md) — 議事録をMarkdownプレビューとテキスト編集へ絞り、生成は明示操作にする。
- [ADR 0007 限定的な前進更新と追加復元](0007-forward-updates-backup.md) — 旧版の前進更新と復元に関する過去の判断。
- [ADR 0008 完成版の位置付けとOKF文書管理](0008-release-documentation.md) — 現行仕様・手順・判断理由をOKFへ集約する。

- [ADR 0009 完成WAVを残して作業音声を整理する](0009-completed-wav-cleanup.md) — Windows・macOSでWAV確定後の作業音声を整理し、外部原本と未救出音声を保持する。
- [ADR 0010 範囲別PR検査とmain成果物の公開](0010-devsecops-release.md) — 公開前の検査、Releases画面でのタグ管理、署名処理の分離。
- [ADR 0011 モデル利用条件の確認とStore成果物の出自検証](0011-oss-model-disclosure.md) — モデル条件の表示・オフライン原文確認と、Store提出前の成果物出自検証。
- [ADR 0012 起動時の案内と明示操作の分離](0012-startup-notices.md) — 旧ランタイムの更新案内に関する過去の判断。
- [ADR 0013 録音音声を分割CAFへ一本化する](0013-single-recording-segments.md) — 旧分割CAF方式の設計と救出条件。
- [ADR 0014 録音と取り込みを直接WAVへ保存する](0014-direct-wav-recording.md) — 録音中に単一WAVを合成し、確定証拠と専用の旧音声救出で保存を保つ。
- [ADR 0015 リリースの確認状況を文書へ記載しない](0015-release-status-outside-docs.md) — 版ごとの準備・配布・評価の確認状況を製品概要から外し、公開状況はGitHub Releasesで確認する。
- [ADR 0016 Storage分割で維持するトランザクションと削除フェンス](0016-storage-transaction-boundaries.md) — ジョブの確定、削除、バックアップ、復元、保存先切替の境界を定める。
- [ADR 0017 会議のタグの保存とバックアップ形式 10](0017-meeting-tags.md) — タグを2つのテーブルへ保存し、使われないタグを同じトランザクションで消し、バックアップを format 10 へ上げる。
- [ADR 0018 話者分離を操作したときだけ行う](0018-on-demand-speaker-separation.md) — 保存後の自動処理は文字起こしだけにし、話者分離は別の工程にする。DB を schema 45、バックアップを format 11 へ上げる。
- [ADR 0019 Nemotron の話者分離を専用ヘルパーで実行する](0019-nemotron-diarization-helper.md) — 話者分離に Nemotron 3 Diarization を追加して【おすすめ】にし、C API を別プロセスから呼ぶ。
- [ADR 0020 モデルの構成から起動しない実行ファイルを外す](0020-models-without-check-only-programs.md) — モデルは重み・通知・読み込むライブラリで構成し、実行ファイルを持つ保存済みの構成も使い続ける。DB を schema 46、バックアップを format 12 へ上げる。
- [ADR 0021 自分で変換した文字起こしモデルを配布する](0021-self-converted-asr-model.md) — Haas-ja-v1.5 を sherpa-onnx で動く ONNX（INT8）へ変換し、このリポジトリのモデル用の Release から配布する。
- [ADR 0022 話者の交代で発言を分ける](0022-split-utterances-at-speaker-changes.md) — 文字ごとの時刻を発言と一緒に保存し、話者分離の結果で発言を分ける。DB を schema 47、バックアップを format 13 へ上げる。
- [ADR 0023 最新の文字起こしだけを残す](0023-keep-only-latest-transcript.md) — 最新ではなくなった文字起こしの中身を消し、IDと内容ハッシュだけを残す。
- [ADR 0024 モデルの中身は導入時に確かめ、以後はサイズ・更新日時・ファイルIDで確かめる](0024-model-content-checked-at-installation.md) — 処理のたびのハッシュ計算をやめる。失う検出と残す照合を定める。

[ドキュメント目次へ戻る](../index.md)
