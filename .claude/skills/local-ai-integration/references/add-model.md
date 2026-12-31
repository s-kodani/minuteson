# モデルを追加するときの確認項目

既存と同じ形式のモデルを足す例として、1.3.0 の議事録モデル Gemma 4 E2B IT（Q4_K_M、#393）を挙げる。既存の Gemma 4 E4B IT と同じ llama.cpp の形式で、16ファイルを変えた。モデルの定義とテストだけで足りるため、UI やジョブのコードは変えない。

- 定義（`app/model-catalog/`）：
  - `model-definitions.json` に、Windows と macOS の両方を `targets` に持つ1件を足す（`tokenLimits`・`manifest`・`files`・`sources`）。
  - `macos.json` は定義から生成する。`python tools/mon_model_catalog.py` で更新し、`--check` で一致を確かめる。手で書かない。
  - `model-license-policy.json` に、モデル本体の容量・SHA-256、利用条件の名前、必要な通知（名前・SHA-256・出典）を足す。通知は同じ系列（E4B）と同じ原文を使い、その SHA と出典を写す。
- 取得元：取得元のコミット、容量、SHA-256 を固定する。ダウンロードした実ファイルの容量と SHA-256 で確かめ、コミットメッセージの数字や他のモデルの値を写さない。公式の版（モデルカードのコミット）も固定する。
- 利用条件の通知：利用条件の名前・要約・必要な通知を、定義とライセンスのポリシーの両方に入れる。準備成功を利用条件の確認済みとしない。
- サンプリング引数（`crates/mon-processing/src/generation/llama.rs` の `model_arguments`）：モデルの容量と SHA-256 の組で選ぶ。名前では選ばない。モデルの推奨値を一次資料で確かめて足し、`llama_tests.rs` の期待も足す。足さないと、どの組にも当たらないモデルの既定（`--temp 0`）で動き、推奨の設定にならない。
- 生成の上限：入力・出力・コンテキストは `model-definitions.json` の `tokenLimits` が正本で、`model_budget.rs` は容量と SHA の一致するものを読む。コードは足さず、一覧のテストの件数だけを直す。
- 件数を固定したテストを、足した数だけ直す。
  - Rust：`crates/mon-model-download/src/model_official_catalog.rs`、`crates/mon-models/src/license/tests.rs`（モデルの数と、通知の原文・出典の検査）、`crates/mon-processing/src/generation/acceleration_tests.rs`、`model_budget.rs`、`app/src-tauri/src/windows_integration_tests.rs`（全件とエンジン別）。
  - TypeScript：`app/tests/model-download-state.test.ts`、`model-selection-state.test.ts`、`model-embedded-notices.test.ts`（通知の参照数。通知のファイルの数だけ増える）、`windows-model-download-state.test.ts`（夜間の full でだけ動く）。
  - Python：`tests/test_mon_model_catalog.py`（既存の定義の recipe が変わっていないことの照合にも、新しい ID を除外して足す）。
  - ブラウザー：`app/tests/all-model-choices-browser-check.js`、`qwen35-models-browser-check.js`（選択肢の並び）。
- 仕様書：`docs/spec/models.md` の対応モデルの表に足す。候補の総数や全ファイルのハッシュは、文書へ複製しない。
- 変えない物：既定のモデルとおすすめの表示は、依頼がなければ変えない。未評価のモデルを、カタログへ足しただけでおすすめにしない。

ほかのブランチもモデルを足している場合は、件数の固定が合わなくなる。[ブランチをまとめるとき](../../desktop-branch-bundling/SKILL.md)に実際の数を数え直す。
