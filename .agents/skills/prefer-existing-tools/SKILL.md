---
name: prefer-existing-tools
description: "Before building custom tooling, scripts, test runners, CI helpers, caches, or in-house frameworks, research whether a maintained existing tool or a built-in feature already solves the problem. Use when planning or reviewing any new tool, script, or infrastructure code, and when an existing custom tool is being extended."
---

# 既存のツールを先に探す

自前の仕組み（テストの実行ツール、CI の補助スクリプト、キャッシュ、ビルドの手順、変換や検査の道具など）は、作るほど保守の負担と不具合の原因が増える。
新しく作る前と、既存の自前の仕組みを広げる前に、保守されている既存のツールや、言語・ビルドシステム・CI の標準機能で足りるかを先に調べる。

## 調べる順序

1. 使っている言語・ビルドシステム・CI の標準機能（例：Cargo の `-p` の複数指定、`--timings`、プロファイル、GitHub Actions の標準の仕組み）。
2. 広く使われ、保守が続いている既存のツール（例：Rust のテストの並列実行は cargo-nextest、コンパイル結果のキャッシュは sccache、CI のキャッシュは Swatinem/rust-cache）。
3. どちらでも足りない場合に限り、自前で作る。

## 調べた結果の残し方

- 設計の相談や PR 本文に、検討した既存のツール・機能と、採用した理由または採用しなかった理由（機能不足、OS の非対応、ライセンス、セキュリティ、保守の停止など）を書く。
- 既存のツールを採用する場合は、版を固定し（CI では Action のコミット SHA やツールの版）、導入前後の結果（テストの件数・名前、所要時間）を比べて同じ検査になっていることを確かめる。
- 自前の仕組みを残す場合も、既存のツールで置き換えられる部分がないかを確かめ、置き換えられる部分は置き換える。

## このリポジトリでの注意

- 依存の追加は `SECURITY.md` と `docs/guides/devsecops.md` の方針（版の固定、ハッシュの照合、ライセンスの確認）に従う。
- Windows と macOS の両方で同じように動くことを確かめる（片方の OS だけのツールで機能差を作らない）。
- CI のツールを置き換える場合は、テストの選び方（quick・heavy・full）、子プロセスのテスト、ignored のテストが同じに扱われることを、導入前後のテスト一覧で照合する。
