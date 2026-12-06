---
name: desktop-rust-module-moves
description: "Move Rust files or modules, split a crate, or relocate tests and test helpers between workspace crates without changing behavior. Use for crate splits, module reorganization, and build-time refactors; not for ordinary feature changes inside one module."
---

# Rust のモジュール移動とクレート分割

動作・IPC・保存形式・配布物を変えずに、Rust のファイル・モジュール・テストを別の場所やクレートへ移すための手順。
#255 の分割で繰り返し CI を落とした原因を、移動の前に潰すことを目的にする。

## 移す前に、元のパスを参照している場所を洗い出す

Rust のファイルを移すと、Rust 以外の場所にあるパスの参照が壊れる。移す前に元のパス（`app/src-tauri/src/...` など）をリポジトリ全体で検索し、移動と同じ変更で直す。

- Rust のソースをパスで読むフロントエンドのテスト（`app/tests/*.test.ts`）。ソースの文字列を正規表現で検査するものは、移動に伴う呼び出し側の書き方の変化（`crate::` → クレート名、引数の改行）にも合わせる。
- Rust のソースをパスで読む Python のテスト（`tests/*.py`）。
- `docs/` の Markdown の相対リンク（`make check-docs` の lychee で検査する）。
- `.gitattributes` のパス指定（SQL などの改行の指定）。
- CI のテストの分類（`tools/rust-test-suites.json`、`tools/mon_ci_native_tests.py`、`tools/mon_ci_scope.py`）と、先に開始するテスト名（`.config/nextest.toml`）。

Rust だけの変更でも、CI の対象判定によってはフロントエンドや Python のテストが PR で実行されず、main で初めて落ちる。上の検査は手元で実行する。

- フロントエンド：`app` で `node --experimental-strip-types --test tests/*.test.ts`
- Python：`python3 -m unittest discover -s tests`（一部だけでなく全件）
- 文書：`make check-docs`（`make` がない場合は `python tools/mon_docs.py` と `lychee 'docs/**/*.md' README.md SECURITY.md`）

## OS ごとにしかコンパイルされないコードを確かめる

`cfg(unix)`・`cfg(target_os = "macos")`・`cfg(windows)` の項目は、そのOSでしかコンパイルされない。Windows だけで検証した移動は、macOS 専用のテストや `super::` の深さ、`use` の不足で macOS の CI を落としやすい。

- 移した範囲の cfg 付きの項目と、その参照を検索で確かめる。
- PR を作る前に、もう一方のOSで `cargo test -p <クレート> --no-run`（必要なら `--all-targets`）を通す。積み重ねた複数のブランチは、先端から確かめると早い。
- 実行できないOSは「未検証」と明記し、そのOSの担当に確認を渡す。

## テスト用の補助を、クレートをまたいで公開する

`cfg(test)` の項目はクレートの外から見えない。別のクレートのテストから使う補助を `cfg(test)` だけで公開すると、利用側のテストのビルドで大量のエラーになる。

- 他のクレートのテストから使う項目は `#[cfg(any(test, feature = "test-support"))]` で公開する。
- `test-support` の feature は、利用側の `[dev-dependencies]` からだけ有効にする（`mon-storage = { path = "../mon-storage", features = ["test-support"] }` など）。通常の依存で有効にせず、製品のビルドに入れない。
- DB 接続などの内部の資源を、テストのために公開しない。下位のクレートから `mon-desktop` への依存を作らない。

## テストを消さない・弱めない

移動の作業では、テストが静かに消えたり、本物の部品がスタブに置き換わったりしやすい。

- 移動の前後で各クレートの `cargo test -- --list` を取り、テスト名の和集合が移動（モジュールのパスの変化）だけで一致することを確かめる。追加・削除があれば理由を示す。
- 移した先で本物の部品を使えないテストは、スタブで代用せず、本物を使える場所（統合テストなど）に置く。
- 全件の結果は、失敗を既知のものと比べて報告する。

## CI の絞り込みを確かめる

新しいクレートを作ったら、CI の quick・full でそのクレートのテストが実際に選ばれ、絞り込まれることを確かめる。

- `tools/mon_ci_native_tests.py` の出力（`[rust-tests] suite=quick: N of M` など）で、各テスト実行ファイルの件数を確かめる。
- 新しいクレートを分類（`tools/rust-test-suites.json`）と対象判定（`tools/mon_ci_scope.py`）に登録する。

## ビルド時間を比べる

分割の効果は、前後を同じ作業の中で続けて測って比べる。日を分けて測った値どうしは、同じコミットでも20秒以上ずれることがある。

- 前後のコミットを同じ条件（依存はビルド済み、ワークスペースのクレートだけ `cargo clean -p`）で、3回ずつ測って中央値を使う。
- 最初からのビルドと、代表的なファイル1つを変えたあとの再ビルドの両方を測る。
- `--timings` で最長のコンパイル単位を確かめ、全体の時間が縮まない理由を説明できるようにする。
- Windows の Rust では `TAURI_CONFIG={"bundle":{"resources":null,"externalBin":null,"active":false}}` を指定する（[テストの手引き](../../../docs/guides/testing.md)）。

## 後片付け

計測用の一時ターゲット・ログ・`--timings` の HTML は `output/<作業名>/` の下に作り、報告に必要なもの以外は削除する（`AGENTS.md` の「検証後の後片付け」）。
