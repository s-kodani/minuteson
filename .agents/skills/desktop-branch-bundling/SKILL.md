---
name: desktop-branch-bundling
description: "Bundle several parallel branches into one branch and one pull request so CI runs once. Use when combining parallel work, cherry-picking branches in dependency order, resolving cross-branch drift such as model counts or shared spec tables, and preparing the merged PR body and platform checklist."
---

# 並行のブランチを1つにまとめる

リポジトリの方針では、並行して作った作業は1つのブランチに集め、PR を1つにして CI を1回で済ませる。
各ブランチが単独で通っていても、まとめた結果で通るとは限らない。取り込みの手順と、まとめたあとにだけ出る不整合の探し方を定める。

## 取り込みの順番

- 最新の `main` から新しいブランチを作り、依存の順（先に必要な変更から）に `git cherry-pick` する。コミットの単位・作者・メッセージを保つ。マージコミットや squash でまとめ直さない。
- 取り込む前に、各ブランチの `git log --oneline main..<ブランチ>` を見て、取り込む対象のコミットだけが出ることを確かめる。古い `main` から分岐したブランチは、分岐点（`git merge-base`）から今の `main` までに変わったファイルを `git diff --stat <分岐点> main` で確かめ、同じファイルを両方が変えていないかを先に見る。
- 競合の解消は、その cherry-pick のコミットに含める。まとめたことで要る追加の修正（競合しなかったが合わなくなった箇所）は別のコミットにし、コミットメッセージに、どのブランチとどのブランチが何で合わなくなったかの理由を書く。

## 競合しなくても合わなくなる箇所を探す

2つのブランチが同じ件数や表を別々に書き換えると、片方の値のまま競合なしで取り込まれ、まとめた結果では合わない。Git は同じ行を変えたときしか競合にしないため、行が離れていると見逃す。

合わなくなりやすい値は次のとおり。1.3.0（#392・#393）では、モデルの増減が重なり、どちらのブランチにも無い値が正解になった。

- 公式カタログの件数（`crates/mon-model-download/src/model_official_catalog.rs`）。
- 通知の参照数（`app/tests/model-embedded-notices.test.ts`）と、一意な通知の数。
- Windows の IPC の実データを読む検査（`app/tests/windows-model-download-state.test.ts`）の件数とエンジン別の件数。

モデルを足すブランチでは、件数を固定したテストの一覧が[モデルを追加するときの確認項目](../local-ai-integration/references/add-model.md)にある。
次の順で探す。

1. 各ブランチの差分から、数を比べる行を抜き出す（`git diff main...<ブランチ> -U0 | grep -E '^[-+].*(assert|len\(|length|count)'`）。2つ以上のブランチが同じ値や同じ表を変えていれば、まとめた後の実際の値を数えて直す。
2. モデルの件数・エンジン別の件数・一覧を固定したテストを、まとめた後の実際の値で確かめる。Rust（`crates/mon-models`・`mon-processing`・`mon-model-download`・`app/src-tauri/src/windows_integration_tests.rs`）、TypeScript（`app/tests/*.test.ts`）、Python（`tests/test_mon_model_catalog.py`）、ブラウザーの検査（`app/tests/*-browser-check.js`）のすべてを見る。
3. 仕様書の同じ表を複数のブランチが変えた箇所（`docs/spec/models.md` など）と、片方のブランチが消したもの（例：クレジットの区分「主要な利用技術」の廃止）をもう片方が参照していないかを検索で確かめる。
4. 数を直すときは、数字だけを合わせない。実際に数えた値か、テストの実行結果で確かめる。

## CI の PR では動かないテストを手元で動かす

PR の CI は、変更したクレートの quick だけを動かす。夜間・手動の full（`MON_CI_FULL`）でだけ動くテストは、まとめた後に手元で動かさないと、main に入ってから夜間で初めて落ちる。見分け方は次のとおり。

- `.github/workflows/desktop-platform-build.yml` の `env.MON_CI_FULL == 'true'` のステップ（例：Windows の「Validate Windows capture and model catalog」、macOS の `--suite full`）。
- `tools/rust-test-suites.json` の `heavy`（例：`windows_integration_tests::`）。`tools/mon_ci_native_tests.py --suite quick` は動かさない。
- 環境変数がないと skip するテスト（`app/tests` の `skip:`）。PR では skip と表示され、成功に見える。

例：`app/tests/windows-model-download-state.test.ts` は、Rust の `windows_integration_tests` が環境変数 `MON_WINDOWS_MODEL_OPTIONS` のパスへ書く Windows の IPC の実データを読む。PR では skip され、夜間の full でだけ動く。Windows で次のように動かす（準備と重い側の手順は[テストの手引き](../../../docs/guides/testing.md)）。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File app/prepare-windows.ps1
$env:MON_WINDOWS_MODEL_OPTIONS = "$PWD/output/<作業名>/model-options.json"
python tools/mon_ci_native_tests.py --suite heavy
node --experimental-strip-types --test app/tests/windows-model-download-state.test.ts
```

Rust のテストを動かす道具は `tools/mon_ci_native_tests.py` である。実行後は環境変数を解除し、`output/<作業名>/` の生成物を削除する。

## 各ブランチの報告と突き合わせる

- 各ブランチが報告した件数（成功・失敗・スキップ）を表にし、まとめた結果と突き合わせる。期待は、`main` の件数に各ブランチの増減を足した値。
- 減ったテスト、スキップの増加、名前の消えたテストは、1件ずつ名前で原因を調べる。`cargo nextest list` や `node --test` の一覧を、`main` とまとめた後で比べる。
- 件数を合わせるために、テストを消す・skip にする・期待値を弱めることをしない。件数だけを合わせて確認を弱めない。

## まとめたブランチの確認と PR

- 画面を変えたブランチを含む場合は、まとめた結果の画面のスクリーンショットを撮る。撮り方と許可は[デスクトップUIの品質確認](../desktop-ui-quality/SKILL.md)に従う。
- PR 本文は、各ブランチの下書きを[PR の形式](../github-pr-workflow/SKILL.md)に沿って1つに統合する。関連 Issue は、閉じるものを `Closes #番号` で1行ずつ並べる。
- macOS で確かめる点を一覧にして PR 本文の「検証」に書く（Windows だけで確かめたものを macOS の成功にしない）。例：macOS の WebKit のブラウザー検査、`macos.json` が生成元（`tools/mon_model_catalog.py --check`）と一致すること、macOS の heavy（先に `app/build-macos.sh` が要る。[テストの手引き](../../../docs/guides/testing.md)）、画面を通る導入・更新の操作。
- まとめる前の各ブランチと作業用のコピーは、Git に反映されていることを確かめてから整理する。
