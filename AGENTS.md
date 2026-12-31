# 作業ルール

## Issue・PRの形式

- Issueの形式導入・更新や本文の作成・編集には、[github-issue-workflow](.agents/skills/github-issue-workflow/SKILL.md)を使い、リポジトリのIssueフォームを正本にする。
- PRの形式導入・更新や本文の作成・編集には、[github-pr-workflow](.agents/skills/github-pr-workflow/SKILL.md)を使い、リポジトリのPRテンプレートを正本にする。
- 本文は日本語を既定とする。形式導入や下書きの依頼だけでGitHubへ投稿せず、作成・更新の依頼範囲に従う。

## スキルの置き場所

- スキルの正本は`.apm/skills/`に置く。`.agents/skills/`（Codex・Cursor用）と`.claude/skills/`（Claude Code用）はAPMが展開したコピーなので、直接編集しない。
- スキルを編集する前に、そのチェックアウト（clone・worktree）で`apm install`を1回実行する。実行せずに編集すると、次の`apm install`がコピーの上書きを拒む。
- スキルを変えたら`apm install`を実行し、展開されたファイルと`apm.lock.yaml`も同じコミットに含める。`apm audit --ci`が通ることを確認する。CIは正本とコピーの不一致で失敗する。

## コミット前の整形

- Rust のコードを変更したら、コミットの前に `cargo fmt --all` を実行し、`cargo fmt --all --check` が通ることを確認する。CI の `native` ジョブは整形の差分で失敗する。
- 別の担当（ワーカー）に作業を指示する場合も、この確認を指示に含め、PR を作る前に結果を確かめる。

## コミット前の静的解析

- Rust を変更したら `make lint-rust`（`cargo clippy --workspace --all-targets --locked -- -D warnings`と、製品の構成の`cargo clippy --workspace --locked -- -D warnings`）、`app/` の TypeScript を変更したら `make lint-app`、`tools/`・`tests/` の Python を変更したら `make lint-python` を実行し、警告が 0 件であることを確認する。CI は警告で失敗する。
- 警告は直す。警告を消すために、`cfg(test)`・`test-support`・OS 別のコードを削除しない。別の構成で使われる import やコードは、理由を添えた `allow` か `cfg_attr` にする。手順と方針は[開発フローの「静的解析」](docs/guides/development-workflow.md)を参照する。

## 録音データフロー図の保守

- 録音パイプライン（`probes/windows-capture/`、`probes/macos-capture/Sources/`、`crates/mon-core/src/capture/`、`crates/mon-core/src/media/voice.rs`、`crates/mon-capture-ffi/`、録音の保存・回復処理）のふるまいを変える場合は、同じ作業で[録音データフローのアニメーション](docs/diagrams/recording-flow.html)への影響を確認し、必要なら更新する。draw.io・PNG・[録音の仕様](docs/spec/recording.md)と内容をそろえる。
- 図に表した数値や判定を変えたら、HTML内の`code-facts`も更新する。`make check-docs`が実装との不一致を検出する。
- 更新が不要な場合は、PRの「ドキュメント」欄に理由を書く。

## 検証後の後片付け

- 検証用の生成物（テスト一覧、ログ、比較用に展開したソースやその圧縮ファイル、一時的なビルドのターゲット、検証用の補助スクリプトなど）は、作業ごとのフォルダー `output/<作業名>/`（例：`output/issue-255/`）の下に作る。`output/` は `.gitignore` の対象なので、誤ってコミットされない。リポジトリの直下や `tools/` などの管理対象のフォルダーには置かない。
- テストが一時フォルダー（TempDir）の名前を変えて退避するときは、退避先を別の TempDir の中にする。拡張子を付けた兄弟の名前に変えると、一時フォルダーの外に残る（#360）。
- コミットの前に `git status` を実行し、意図しない未追跡のファイルがないことを確認する。
- 別の担当（ワーカー）に作業を指示する場合も、生成物の置き場所とこの確認を指示に含める。
- 検証が完了したら、同じ作業内で不要な生成物を削除する。検証用ビルド、そのコピーや圧縮ファイル、合成・一時データ、ログ、レポート、スクリーンショット、トレース、検証用の補助スクリプトを残したままにしない。
- `output/` だけでなく、今回作成した検証専用アプリの保存先・ログ・キャッシュも整理する。対象の来歴と所有を確認し、使用中のアプリやプロセスを正常終了してから削除する。
- 未コミット差分やソースの保存を削除する前に、Gitへの反映または後続版への集約を確認する。未反映の作業は削除しない。
- ユーザーが成果物として保持・配布・確認を求めたものや、継続中の原因調査に必要な記録は保持する。利用中のデータ、無関係な既存成果物、共有の依存・ビルドキャッシュを一括削除しない。
- 最終報告前に不要物の削除を確認する。保持した検証成果物がある場合は、保存場所と保持理由を簡潔に伝える。
