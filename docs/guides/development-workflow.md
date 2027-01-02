---
type: "Guide"
title: "GitHubでの開発とリリース"
description: "ブランチ・PR・文書更新・必須検査と、mainの最終ビルドを再利用する手動公開と、承認後のStore送信。"
tags: ["development", "github", "release"]
status: "stable"
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/.github/workflows/desktop-platform-build.yml"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/.github/workflows/desktop-daily.yml"
  - resource: "https://github.com/s-kodani/minuteson/blob/cd647f3d8c5917619f266eba8d2112d909182862/.github/dependabot.yml"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/.github/workflows/release-controller.yml"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/.github/workflows/release-build.yml"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/tools/mon_release.py"
  - resource: "https://github.com/s-kodani/minuteson/blob/16fc32b82fe1d521acbc691951e4f47a9d1445fd/tools/mon_ci_scope.py"
  - resource: "https://docs.github.com/en/communities/using-templates-to-encourage-useful-issues-and-pull-requests/configuring-issue-templates-for-your-repository"
  - resource: "https://docs.github.com/en/pull-requests/concepts/helping-others-review-your-changes"
---

# GitHubでの開発とリリース

## AIエージェントのスキル

作業手順のスキルは`.apm/skills/`を正本にし、[APM](https://github.com/microsoft/apm)（Agent Package Manager）で各ツールの読む場所へ展開します。展開したファイルもコミットするため、スキルを使うだけならAPMは不要です。

| 場所 | 読むツール | 編集 |
|---|---|---|
| `.apm/skills/` | なし（正本） | ここを編集する |
| `.agents/skills/` | Codex・Cursor | しない（APMが書く） |
| `.claude/skills/` | Claude Code | しない（APMが書く） |

スキルを追加・変更・削除するときは、次の手順で行います。

1. APM 1.0.2を入れます。Windowsは`winget install --id Microsoft.APM --exact --version 1.0.2`、macOSは`brew install apm`です。0.31.0などの古い版は`apm.lock.yaml`の形式を読めないため、`brew upgrade apm`で更新します。
2. 編集の前に、リポジトリの直下で`apm install`を1回実行します。cloneやworktreeごとに必要です。
3. `.apm/skills/`を編集し、もう一度`apm install`を実行します。
4. `make check-skills`（`apm audit --ci`）で、正本・コピー・`apm.lock.yaml`の一致を確かめます。
5. `.apm/`・`.agents/`・`.claude/`・`apm.lock.yaml`を一緒にコミットします。

APMは、自分が書いたファイルの記録をGitの外（`~/.apm/`と`.apm-local/`）に持ちます。手順2を飛ばして編集すると、記録がないため`no trustworthy local deployment baseline`で止まります。その場合は、`git status`で`.agents/skills/`と`.claude/skills/`に変更がないことを確かめてから、`apm install --force`を1回実行します。`--force`は変更のあるコピーも上書きするため、ふだんは使いません。

コピーを直接編集すると、`apm install`はその変更を残して警告し、CIは失敗します。変更を正本へ移してからコピーを`git restore`で戻し、`apm install`を実行します。展開先のツールは`apm.yml`の`targets`で指定します。

## 開発の流れ

最新の`main`から作業ブランチを作り、コード・テスト・関連文書を同じPRで更新します。作業中の変更がある場合は専用worktreeで分け、他の変更を混ぜません。

1. 目的に対応するブランチを作成します。例は`fix/audio-import`や`perf/ci-artifact-promotion`です。
2. 実装・必要なテストと、変更した仕様・操作・制約の文書を更新します。
3. ブランチをpushし、`main`向けPRを[PRテンプレート](../../.github/pull_request_template.md)に沿って作成します。変更後の動作、検査結果、未実施の検証、文書更新先を記載します。
4. `CI gate`・`Security gate`の成功と差分を確認してマージします。保守担当者1名の運用ではPR承認数を0にし、本人が確認してマージします。
5. リリースするときは、mainの対象SHAでRelease candidateを実行し、成果物を手元で検証してからReleaseを下書きします。

Dependabotは毎週月曜10:00（日本時間）に更新PRを作成します。[DevSecOps運用](devsecops.md#githubの初期設定)の条件と通常のPR検査を通し、担当者が取り込みます。

```mermaid
flowchart TD
    pr[PRの差分に応じた検証] --> main[mainへマージ]
    main --> quick[Main build・Main security validation]
    main --> night[夜間の全件検証]
    main --> candidate[対象SHAでRelease candidateを手動実行]
    candidate --> full[候補の全件検証・セキュリティ検査]
    full --> build[正式EXE・MSIX・署名公証済みDMGを保存]
    build --> local[同じ成果物で最終ローカル検証]
    local --> draft[固定SHAのRelease下書きを保存]
    draft --> attach[保存済み成果物を自動添付]
    attach --> publish[担当者がPublish release]
    publish --> tag[新規タグ作成・添付済み成果物を公開]
    tag --> approval[ActionsでStore送信を承認]
    approval --> store[同じMSIXをStoreへ送信]
    store --> poll[提出IDでGET状況照会]
```

## Rustの版の固定

使うRustの版は[`rust-toolchain.toml`](../../rust-toolchain.toml)で固定します。リポジトリ内で`cargo`・`rustc`を実行すると、rustupがこの版を選びます。未導入の場合は取得するため通信が必要です。環境変数`RUSTUP_TOOLCHAIN`と`cargo +<版>`の指定は固定より優先されるため、通常の開発では使いません。

現在の固定版は1.100.1です。指定のない`stable`を使うと、手元だけが新しい版になり、CIと違う結果になります。

Rust 1.100系では、Windowsの録音ヘルパーがRustの静的ライブラリをリンクするために`synchronization.lib`が必要です。[CMake定義](../../probes/windows-capture/CMakeLists.txt)でリンク先を指定しています。[macOSの所有エンジン検査](../../crates/mon-processing/src/local_engine/guard_test_executable.rs)は、旧配置の`debug/deps`と、1.100系の`debug/build/<パッケージ>/<ハッシュ>/out`の両方を扱います。

版を上げる場合は、互換性への対応と次の更新を同じPRで行い、Desktop platform validationの`full`で確認します。

1. `rust-toolchain.toml`の`channel`を更新します。
2. `.github/workflows/`で`dtolnay/rust-toolchain`を使う箇所の`toolchain`を同じ版へ揃え、入力を受け取るActionの固定コミットを確認します。`rust-toolchain.toml`はワークフローの指定より優先されるため、片方だけを変えると指定と実際の版が食い違います。[設定の一致を確かめるテスト](../../tests/test_mon_rust_toolchain.py)で検出できます。
3. この節の固定版と互換性の記述を更新します。

## 静的解析（clippy・ESLint・ruff・swift format）

Rust・TypeScript・Python・Swiftに、各言語の標準の静的解析を入れています。警告はすべて失敗として扱います。警告を残したままマージしません。

| 言語 | ツール | 版の固定 | 設定 | 手元での実行 | CIでの実行 |
| --- | --- | --- | --- | --- | --- |
| Rust | clippy | [`rust-toolchain.toml`](../../rust-toolchain.toml)の`components`（Rustの版と同じ） | [`Cargo.toml`](../../Cargo.toml)の`[workspace.lints.clippy]` | `make lint-rust` | `native`ジョブの`Rust lint (clippy)`と`Rust lint (clippy, product build)`（WindowsとmacOSの両方） |
| TypeScript | ESLint（`@eslint/js`と`typescript-eslint`の推奨設定） | [`app/package.json`](../../app/package.json)の`devDependencies`（範囲指定なし）と`package-lock.json` | [`app/eslint.config.mjs`](../../app/eslint.config.mjs) | `make lint-app`（`npm --prefix app run lint`） | `browser`ジョブの`Frontend lint, tests and build` |
| Python | ruff | [`tools/requirements-lint.txt`](../../tools/requirements-lint.txt)（版とハッシュ） | [`ruff.toml`](../../ruff.toml) | `make lint-python` | `python`ジョブの`Python lint (ruff)` |
| Swift（macOSの録音ヘルパー） | `swift format lint --strict`（Xcode同梱の`swift-format`） | CIの`macos-15`が選ぶXcodeの版（Swift 6.2以上の最初のもの）。手元はインストール済みのXcode | 既定の規則（設定ファイルなし） | `make lint`の最後の行（`cd probes/macos-capture && swift format lint --strict -r Sources Tests Package.swift`） | `native`ジョブのmacOSの`macOS Swift formatting and plist lint`ステップ（ビルドの前） |

`make lint`は、上の4つに加えて、次の2つを実行します。

| 検査 | 手元での実行 | CIでの実行 |
| --- | --- | --- |
| `plutil -lint`（`probes/macos-capture`の`Info.plist`と`PrivacyInfo.xcprivacy`） | `make lint`の`plutil -lint`の2行 | `native`ジョブのmacOSの`macOS Swift formatting and plist lint`ステップ（`swift format`の前に実行） |
| `python3 tools/mon_eval.py validate`（評価の設定） | `make lint`の`mon_eval.py validate`の行 | `python`ジョブの`Evaluation configuration validation`（ruffの後）。警告（機器・データセットが未用意など）は失敗にせず、エラーだけが失敗です |

Swiftの整形とplistの検査は、`native`ジョブの実行条件に従います。Swiftやplistを含む`probes/`・`crates/`・`app/src-tauri/`の変更は`native`が動く対象で、`CI gate`が`native`の成功を必須にしているため、指摘があるとPRのCIが失敗します。Swiftのビルドとテストを[省くPR](#変更に応じて実行するmacosのswiftのテスト)でも、この検査は実行します。`updater`だけの実行（更新の検証ツールのみの変更）では、Swiftのステップごと動きません。`plutil`はmacOSにしかないため、Linuxのジョブには入れていません。ビルドの前に動かすので、指摘があればビルドとテストを待たずに失敗します。

Rustの[`clippy.toml`](../../clippy.toml)は、ファイルのChangeTime（`ctime`）を読む関数を`disallowed-methods`で禁止します。ChangeTimeは内容を変えない操作でも進むため、変更の判定に使いません（[判定の方針](../spec/storage.md)）。ChangeTimeだけを進めたファイルを作るテスト用の道具（`mon-native`の`change_time`）のように、どうしても必要な箇所だけ、理由を添えた局所の`allow`にします。

### 手元での実行

```sh
# Rust: rust-toolchain.toml の版で、clippy も一緒に入ります。
# 1回目はテストを含む全対象、2回目は製品の構成（test-support なし）です。
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --locked -- -D warnings

# TypeScript: npm ci の後。
npm ci --prefix app
npm --prefix app run lint

# Python: ハッシュを照合して導入します（仮想環境を推奨）。
python3 -m pip install -r tools/requirements-lint.txt
ruff check tools tests

# Swift・plist・評価設定（macOS。Xcode の swift-format を使います）。
cd probes/macos-capture && swift format lint --strict -r Sources Tests Package.swift && cd ../..
plutil -lint probes/macos-capture/Info.plist probes/macos-capture/PrivacyInfo.xcprivacy
python3 tools/mon_eval.py validate
```

警告が出たら、コードを直します。直せない例外は、規則ごと外さずに、理由を添えた局所の除外にします。

### 規則と除外の方針

- **Rust**：clippyの既定の規則と、コンパイラ自身の警告（未使用のimport・変数・コードなど）を対象にします。`[workspace.lints.clippy]`で対象外にしているのは次の3つです。理由は`Cargo.toml`のコメントにあります。`too_many_arguments`と`type_complexity`は設計の好みに属し、`chunks_exact_to_as_chunks`は録音・再生・変換の音声処理の書き換えが広く、clippyの自動修正がコンパイルできない書き換えを出すためです。
- **Rustの除外の書き方**：`allow`は、その項目に付けます。WindowsとmacOSでは`cfg`が異なるため、片方のOSだけで出る警告があります。**警告を消すために、`cfg(test)`・`test-support`・OS別のコードを削除しません。** 別の構成で使われているimportやコードは、理由を添えた`#[allow(...)]`か、`#[cfg_attr(windows, allow(...))]`のように片方のOSだけの除外にします。試験用（`test`・`test-support`）でだけ使う項目は、製品の構成では未使用になります。`#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]`のように、製品の構成だけの除外にします。型の幅がOSで違う値（例：`libc::S_IFMT`）のキャストは、一方で不要に見えても残して、`#[allow(clippy::unnecessary_cast)]`で除外します。`mon-capture-ffi`だけは、`missing_safety_doc`を対象外にしています。関数ごとの`# Safety`を足すと、生成するCヘッダー`include/mon_capture.h`と、それを使うSwiftの入力が変わるためです。
- **TypeScript**：`@eslint/js`と`typescript-eslint`の`recommended`です。次の調整だけを加えています。テストは`any`を許し、`tests/**/*.js`のブラウザー用の断片は式文として評価されるため`no-unused-expressions`を外します。`src/**`は入力検証で制御文字を拒否する正規表現があるため`no-control-regex`を外します。先頭が`_`の未使用の変数・引数は、`tsc`の`noUnusedParameters`と同じく意図した無視とします。
- **Python**：`E4`・`E7`・`E9`・`F`（従来の既定）と、flake8-bugbearの`B`です。1行に複数の文を書く`E701`・`E702`（このリポジトリの書き方）と、`zip`の`strict`を求める`B905`は対象外です。`sys.path`を調整してからimportするテストは、`ruff.toml`の`per-file-ignores`で`E402`をファイル単位で外しています。構文エラーも`E9`で検出するため、`python3 -m compileall`は使いません。
- **Swift**：`swift-format`の既定の規則で、`--strict`により指摘（警告）をすべて失敗にします。設定ファイル（`.swift-format`）は置いていません。`swift-format`はXcodeに同梱され、版を単独では固定できません。CIでは`macos-15`のランナーが選ぶXcode（Swift 6.2以上の最初のもの）の版、手元ではインストール済みのXcodeの版で動くため、Xcodeの版が変わると指摘が増減することがあります。その場合は、版の差による指摘を直してから、ランナーのXcodeの更新を取り込みます。

### 版の更新

どのツールも版を固定し、更新は依存の更新と同じように、専用のPRで行います。

1. **clippy**：Rustの版と同じです。[Rustの版の固定](#rustの版の固定)の手順に従います。版を上げると新しい規則が増えるため、警告を直してから`channel`を更新します。
2. **ESLint**：`app`で`npm install --save-dev --save-exact eslint@<版> @eslint/js@<版> typescript-eslint@<版> globals@<版>`を実行し、`package.json`と`package-lock.json`を一緒に更新します。`typescript-eslint`が対応する`typescript`と`eslint`の範囲、Nodeの版を確認します。
3. **ruff**：`tools/requirements-lint.txt`の版と、PyPIの公開ファイル（全プラットフォームのwheelとsdist）のSHA-256を更新します。導入は`python3 -m pip install --require-hashes -r tools/requirements-lint.txt`で確かめます。

どの更新でも、警告の件数が増えた箇所を直し、`make lint-rust`・`make lint-app`・`make lint-python`が通ることをPRで確かめます。

## Issue・PRの形式

本文は日本語を既定とし、1つの目的に絞ります。大きな変更は先にIssueで課題・目的・範囲を共有し、PRには関連Issueを記載します。

### Issue

GitHubのIssue作成画面で、次のフォームを選択します。重複するIssueを検索してから作成し、既存Issueで同じ問題を扱っている場合は、そのIssueへの追記を検討します。

| 種類 | 記載する情報 | 正本 |
| --- | --- | --- |
| 不具合報告 | 概要、再現手順、期待する動作、実際の動作、環境・バージョン、補足資料 | [不具合フォーム](../../.github/ISSUE_TEMPLATE/01-bug-report.yml) |
| 機能・改善提案 | 解決したい課題、利用場面、提案内容、期待効果・受け入れ条件、代替案、関連Issue・補足資料 | [提案フォーム](../../.github/ISSUE_TEMPLATE/02-feature-request.yml) |
| 開発・保守作業 | 目的、対象範囲、実施内容、完了条件、検証方法、関連Issue | [作業フォーム](../../.github/ISSUE_TEMPLATE/03-task.yml) |

重要項目はフォームで必須とし、補足資料や代替案等は任意です。不明な条件は不明と記載し、推測で補いません。本文・ログ・画像・音声には秘密情報・個人情報・会議データを含めず、再現には合成データを使用します。脆弱性の疑いは[セキュリティ方針](../../SECURITY.md)に従って非公開で報告します。[選択画面の設定](../../.github/ISSUE_TEMPLATE/config.yml)で通常の空白Issueを無効にし、非公開報告窓口を案内します。

### PR

[PRテンプレート](../../.github/pull_request_template.md)に沿って、目的・概要・関連Issue、変更内容、性能・セキュリティへの考慮、検証、文書更新、初期設定・運用への影響を記載します。

変更内容は、次の5項目に分けて書きます。同じ内容を複数の項目に書かず、最も合う1か所に書きます。

| 項目 | 書く内容 |
| --- | --- |
| UI | 画面に見えるもの（配置・文言・色・アイコン・表示項目など） |
| UX | 利用者の操作と体験（操作の手順・結果・待ち時間・通知の出方など） |
| 内部動作 | 利用者から直接は見えない処理（処理の順序・実行の間隔・状態の管理・保存の手順など） |
| I/F | 別のコンポーネントや外部との契約（API・IPC・イベント・公開型・CLI・設定・保存形式など） |
| 例外 | 失敗したときの動作（失敗する条件・エラー応答・通知・取消・復旧・再試行など） |

1つの変更を1つの箇条書きにし、先頭に「追加」「変更」「削除」のどれかを付けます。「変更」は、変更前と変更後を行を分けて書きます。1文を短くし、長い説明を1つの段落や表のセルに詰め込みません。

「変更なし」には理由を書き、未確認の内容と区別します。検査結果には対象環境を添え、未実施の検証・性能測定には理由を記載します。互換性・データ移行・設定・運用手順に影響する場合も明示します。

解決して閉じるIssueには`Closes #番号`を使い、関連するだけなら`Refs #番号`を使います。追加コミットや範囲変更の後は、タイトルと本文を最終差分に合わせて更新します。PR本文の形式を理由に失敗させるCIゲートは設けず、テンプレートとスキルで統一します。

### スキルで作成・整備する

[github-issue-workflow](../../.agents/skills/github-issue-workflow/SKILL.md)と[github-pr-workflow](../../.agents/skills/github-pr-workflow/SKILL.md)は、それぞれ形式の導入・更新と本文の作成・編集に使用します。たとえば「`github-issue-workflow`でこの不具合のIssue本文を下書きして」「`github-pr-workflow`で現在の差分からPR本文を作成して」と依頼できます。

スキルは既存規約とテンプレートを確認し、GitHubツール経由の本文も同じ項目に揃えます。形式導入や下書きだけの依頼では投稿せず、実際の作成・更新は依頼範囲に従います。フォーム・テンプレートはデフォルトブランチへの反映後にGitHubの作成画面へ適用され、既存Issue・PRの本文は一括変更しません。

## PR・日次・リリース前の検証

PRは変更した経路の検査だけを実行します。最終ゲートは常に完了し、実行予定の失敗・取消・省略、変更範囲の判定失敗を拒否します。

| PRの変更 | 実行する主な検査 |
| --- | --- |
| 文書・エージェント向け説明と表示設定のみ | 文書・秘密情報・ワークフロー方針・最終ゲート |
| フロントエンド | フロントエンド／両OSのブラウザー。確認済みの表示用CSSではCodeQLを省略 |
| Rust・共通コア | 通常ネイティブと、影響する他言語（JS/TS・C/C++）のCodeQL。RustのCodeQLはPRでは実行せず、mainのpushと夜間で検査 |
| IPC契約・生成契約・プラットフォーム設定 | フロントエンドとネイティブ・JS/TSのCodeQL |
| Pythonツール・テスト | Python・Python CodeQL。native CIやruntimeの準備ツールでは対応するネイティブ検査も実行 |
| 依存・ワークフロー・未分類ファイル | 関係する検査。未分類・ワークフローは全経路（CodeQLはRustとSwiftを除く） |

PRではRustとSwiftのCodeQLを実行せず、mainのpushと夜間で検査します。言語の選び方は[DevSecOpsの検査と判定](devsecops.md#検査と判定)を参照してください。

正本は[変更範囲判定](../../tools/mon_ci_scope.py)です。削除を含め、renameは削除＋追加として両方を判定します。アプリ同梱Markdown、第三者通知は文書だけの変更に分類しません。

PRでは、対応表に登録したフロントエンドの既存ファイルだけを変更した場合、Nodeテストとビルドを実行し、両OSのブラウザー検査を代表シナリオと変更に対応するシナリオに絞ります。録音ヘルパーのテストソースだけを変更した場合は、該当OSでヘルパーの回帰を実行します。更新署名の検証CLI本体だけを変更した場合は、Cargoの逆依存がないことを確認して両OSでCLIのビルドと関連検査を実行します。共有コード、ファイルの追加・削除、複数領域にまたがる変更では、変更範囲に応じた通常の検査を実行します。差分が取得できない場合は全コンポーネントを検査します。Actionsの変更判定サマリーで選択理由、OS、ブラウザーのシナリオを確認できます。

JavaScriptとPythonのテストはRustのソースを読むため、PRではネイティブの対象になるRustソースの変更で、Pythonの工具テストとNodeのテストも実行します。`Cargo.toml`や`.cargo/`などの共通ビルド設定の変更では、ブラウザーも実行します。Rustが読み込む`app/tests/fixtures/`・`tests/contracts/`・`tests/fixtures/`の変更（案内用の文書を除く）は、ネイティブも実行します。

文書扱いには、`README.md`・`SECURITY.md`・`AGENTS.md`、`docs/`・`assets/readme/`、`evaluation/`のMarkdown、PRテンプレート、Issueフォーム3種類と選択画面の設定を含めます。Issue用ディレクトリ全体を除外せず、登録した4ファイルだけを対象にします。`.apm/skills/`・`.agents/skills/`・`.claude/skills/`配下のMarkdownと各スキルの`agents/openai.yaml`、APMの`apm.yml`・`apm.lock.yaml`も、アプリの検査・ビルドを必要としない作業説明・表示設定として扱います。

音声取り込みfixtureと第三者資料の3ディレクトリ（`model-licenses`・`notices`・`runtime-notices`）の案内用`README.md`、`evaluation/runs/.gitkeep`、worktreeの準備設定（ルートの`orca.yaml`・`.worktreeinclude`）も軽い検査だけを行います。ライセンス本文・通知index・モデル定義・実行スクリプトまで一括除外せず、未知のファイルは引き続き全経路を検査します。文書とコードが混在する変更はコード側の検査を維持し、手動fullは文書だけでも全件を実行します。

通常Rustは、ワークスペースの全ライブラリを1回のCargoコマンドでビルドし、cargo-nextestで実行ファイルをまたいで最大8件を同時に実行します。PRでも全ライブラリのquickを実行します。0件のバイナリテスト・doctestのための追加コンパイルを省き、実行ファイルのリンクは正式パッケージ生成で確認します。全件検証の同時実行数はCPU数です。実行方法は[テストガイド](testing.md#通常重い検証全件の使い分け)を参照してください。

通常ネイティブ検証でも、macOSの録音ヘルパーのSwiftのビルド・テストとWindowsの録音ヘルパーのCMake・CTestを実行します。Windowsの録音ヘルパーのCMake・CTestは、PRでは[録音に関わる変更](#録音処理の変更で実行するwindowsの結合テスト)があるときだけ実行し、mainのpush・夜間・手動の実行では毎回実行します。録音に関わる変更では、WindowsのBluetooth再接続・停止待ち・単一WAVの回帰検査をPR段階で必須とし、推論資材やインストーラーを準備する全件検証まで先送りしません。録音に関わらないPRではCTestを実行しないため、ランナーやツールの更新でCTestが壊れた場合に分かるのは、mainのpushか夜間です。

### 変更に応じて実行するmacOSのSwiftのテスト

macOSの録音ヘルパー（Swift）のビルドとテストは、PRでは関係するファイルが変わった場合だけ実行し、mainのpush・夜間・Release candidate・手動の実行では毎回実行します。Swiftの整形とplistの検査は省きません。

- 対象のファイル：`probes/macos-capture/`、ヘルパーがリンクするRust（`crates/mon-capture-ffi/`と、その依存の`crates/mon-core/`・`crates/mon-contracts/`）、ルートの`Cargo.toml`・`Cargo.lock`・`rust-toolchain.toml`、`.cargo/`、`tests/fixtures/audio-import/`、`tools/select-xcode.sh`、この仕組み自体（`tools/mon_ci_scope.py`とこのワークフロー）。正確な一覧は`tools/mon_ci_scope.py`の`SWIFT_TEST_INPUTS`です。Markdownは対象外です。
- `changes`ジョブの出力`swift_tests`が`false`のときだけ省きます。差分が取得できない場合は実行します。
- 対象外のPRでは実行しないため、ランナーやXcodeの更新でSwiftのビルドやテストが壊れた場合に分かるのは、mainのpushか夜間です。

### 録音処理の変更で実行するWindowsの結合テスト

`windows_integration_tests`と`capture_test`のうち、ビルド済みの録音ヘルパーだけで動くテスト（スイート定義の`helperOnly`）は、これまで夜間の全件でしか実行されず、録音ヘルパーの変更による退行がマージ後まで見つかりませんでした（#427、#432で修正）。PRでは、録音に関わるファイルを変更した場合だけ、Windowsのnativeジョブで録音ヘルパーのCMakeビルドとCTestを実行し、desktopのジョブではその後に`python tools/mon_ci_native_tests.py --suite helper`も実行します。`changes`ジョブの出力`capture_integration`で判定し、CTestは`false`のときだけ省き、helperは`true`のときだけ実行します。

- 対象のファイル：`probes/windows-capture/`、`crates/mon-core/src/capture/`、`crates/mon-core/src/media/`、`crates/mon-capture-ffi/`、ヘルパーのビルドとCTestが使うほかの入力（`crates/mon-core`の`hash.rs`・`lib.rs`・`Cargo.toml`、ルートの`Cargo.toml`・`Cargo.lock`・`rust-toolchain.toml`、`.cargo/`、`tools/mon_windows_capture_dependencies.py`・`mon_windows_parity_assets.py`、`tests/fixtures/audio-import/`）、録音の保存・回復を行うRust（`crates/mon-recording/`、`crates/mon-media/src/`、`crates/mon-storage`の録音・音声の確定と回復、`app/src-tauri/src`の録音・入力状態・音声取り込み・Windowsのファイル操作）、`windows_integration_tests.rs`、この仕組み自体（スイート定義、`tools/mon_ci_scope.py`・`mon_rust_suites.py`・`mon_ci_native_tests.py`、このワークフロー）。正確な一覧は`tools/mon_ci_scope.py`の`CAPTURE_INTEGRATION_INPUTS`です。Markdownは対象外です。差分が取得できない場合は実行します。
- 対象外のPRでは、ヘルパーのCMakeビルド・CTest・helperを実行しません。helperはquickと同じ`TAURI_CONFIG`で実行し、quickのテストの実行ファイルを使い回します。推論ランタイム・モデル一覧の資源の準備（`app/prepare-windows.ps1`）はPRでは実行しません。
- 夜間・Release candidate・手動のfullは、これまでどおり、ignoredを除く全件（録音ヘルパーだけで動くテストも、資源が要るテストも）を1回ずつ実行します。mainのpushと手動のquickは、対象のファイルがあれば同じ段階を実行します。
- 資源が要るテストは、夜間・Release candidate・手動のfullでだけ実行します。
- ignoredのテスト（実モデル・QA・外部フィクスチャなど）は、夜間・Release candidateの全件でも実行しません。例外は、macOSの全件で実行する、Swiftのテストが作る資材を使う2件だけです（`tools/mon_ci_native_tests.py`の`SWIFT_FIXTURES`）。ほかは、変更した人が手元で個別に実行します。分類の根拠と手順は[テストガイド](testing.md#録音ヘルパーだけで動く結合テスト)です。

推論ワーカーのCTestと話者分離ヘルパーの検査も同じ仕組みで、PRでは関係するファイル（`WORKER_TEST_INPUTS`）が変わった場合だけ、macOSのnativeジョブで実行します。`changes`ジョブの出力`worker_tests`が`false`のときだけ省きます。内容と手元での実行方法は[テストガイド](testing.md#推論ワーカーと話者分離ヘルパーのテスト)を参照してください。

mainのコード変更では、[Main build](../../.github/workflows/main-validation.yml)が両OSのネイティブquick全体、Swift／Windows録音ヘルパー、全ブラウザー、Node・Pythonを検査します。[Main security validation](../../.github/workflows/main-security.yml)は同じSHAで全言語のCodeQLと全依存検査を並行して実行し、別の実行結果を記録します。文書だけの変更では文書・方針・秘密情報などを軽量に検査します。

[Desktop full validation](../../.github/workflows/desktop-daily.yml)は毎日03:20（日本時間）を指定して、同じmainのSHAでネイティブ全件、Swift合成、代表モデル、所有境界、全ブラウザーと全セキュリティ検査を実行します。夜間はインストーラー作成・署名を省き、手動実行では従来のQAパッケージ検査を使えます。mainの定期実行と手動実行でWindowsの推論ランタイムを新しくビルドした場合は、全件検証の成功後に[来歴付きのキャッシュ](testing.md)を保存します。夜間の失敗や未実行を調べるときは、Actionsに表示された対象SHAと直近の成功日時を確認し、同じSHAで失敗箇所を再現して、PRの検査選択と照合します。手動の全件の検証は、候補を作らないSHAの確認と、QAパッケージの確認に使います。候補を作るSHAは、Release candidateが全件を検証します。

GitHubの定期実行は指定の時刻には始まりません。2026年12月の実測では、夜間の開始の遅れは中央値で約6時間でした。

macOSのホストランナーを取得できず、ジョブが手順を1つも実行しないまま打ち切られることがあります。この場合は[夜間の再実行](../../.github/workflows/desktop-daily-rerun.yml)が、失敗したジョブを1回だけ再実行します（`gh run rerun --failed`）。対象は、定期実行で起動した`main`の1回目の実行です。テストのジョブが1つでも失敗した夜は再実行しません（`CI gate`・`Security gate`・依存の検査などの`security / policy`以外は、すべてテストのジョブとして扱います）。依存の検査が失敗していた場合は、そのジョブも一緒に再実行します。判定の正本は[再実行の判定](../../tools/mon_nightly_rerun.py)です。

Actionsの**Desktop platform validation → Run workflow**では`quick`／`full`を選びます。既定は`full`で、QAインストーラー・MSIXの内容検証を含みます。この診断用実行はバイナリを配布せず、JSON証跡と診断を残します。ローカルのコマンド・分類は[テストガイド](testing.md)を参照してください。

## 文書を同じPRで更新する

開発フローの正本はこの文書、資格情報とGitHub設定の正本は[DevSecOps運用](devsecops.md)です。OS固有の配布処理は各配布ガイドを参照します。PRに更新先または不要の理由を書きます。CIはOKF形式、リンク・アンカー（[lychee](devsecops.md#文書のリンク検査)）、参照先、目次到達性を検査し、実装との意味の一致は担当者が確認します。

## Releases画面でバージョンタグを管理する

[リリースノートのskill](../../.agents/skills/github-release-notes/SKILL.md)に従い、主な変更内容、ユーザー目線で変わる部分、互換ブレーク内容、対応PRを簡潔にまとめます。検証の詳細は対象のActionsや配布マニフェストへリンクし、更新判断に必要な注意事項は本文に残します。

[初期設定](devsecops.md#自動配布の初期設定)後、次の手順で公開します。

1. `app/package.json`、同ロックファイルのルート版、Tauri設定、Rustの`mon-desktop`の版（`Cargo.lock`を含む）、`README.md`の版を揃えたPRをmainへマージします。例は`1.2.3`です。Pythonのテストが`app/package.json`の値と比べるので、テストに版は書きません。
2. Actionsの**Release candidate → Run workflow**でブランチに`main`を選び、`source_sha`に対象の40桁の完全SHAを入力します。起動は、同じSHAのMain buildとMain security validationが終わってからにします。起動時のmainと入力が一致した場合に、全件検証・全セキュリティ検査を同じ候補実行で行うため、候補を作るSHAには手動のDesktop full validationを起動しません。EXEとMSIXは同じWindows jobで作り、macOSは別jobで署名・公証します。正式DMG・EXE・MSIX、manifest・SBOM・SHA256SUMS・来歴証明をActionsに30日保存します。MSIX原本はStore送信専用の`release-store`で保持します。以前のMain buildで同じSHAの有効な候補があれば、その実行を使えます。
3. 実行サマリーの「最終ローカル検証用の配布物」からダウンロードして手元で確認します。署名・公証済みDMGと正式EXEをそのまま使います。MSIXの手元での確認は[同一原本からのローカル検証](distribution-store.md)に従い、送信には未署名原本を使います。前回公開版から候補SHAまでの利用者に見える画面差分を一覧にし、変更前後のスクリーンショットをユーザーに示して、公開前に許可を確認します。[Storeの説明文・機能一覧・スクリーンショット](distribution-store.md#storeの説明文機能一覧スクリーンショット)が今の画面と合うかも確かめます。直す場合はmainへ反映してから候補を作り直します。
4. 同サマリーの「このコミットのRelease下書きを作成」を開きます。`v1.2.3`と確認した完全SHAが入力されています。GitHub向けの本文と[Microsoft Store向けの文面](../../.agents/skills/github-release-notes/SKILL.md#microsoft-store向けの文面を作る)を用意して**Save draft**します。Store向けの文面はPartner Centerに登録済みの掲載言語すべてに用意します。開始チェックボックスは不要です。
5. controllerの定期実行が保存済み成果物を下書きへ添付します。指定は5分ごとですが、GitHubの定期実行は間引かれ、実際の間隔は数時間です（2026年12月の実測で中央値約6.5時間、最短約3時間）。待たずに添付するには、**Release draft controller → Run workflow**をmainで実行します。再ビルド・再署名は行いません。
6. 添付完了、対象SHA、掲載言語ごとのStore向け文面を確認して**Publish release**を押します。新規タグはこの公開時に作成され、添付済みのバイナリが公開されます。ローカルでのタグpushを通常手順に含めません。タグをpushするだけではReleaseを公開しません。
7. Actionsの**Microsoft Store submission**で、mainの対象実行の**Summary**を開きます。`preview`のサマリーで、言語ごとの文面の全文と、説明文・機能一覧・スクリーンショットを確認し、**Review deployments** → `release-store` → **Approve and deploy**で承認します。同じmainビルドのMSIXと、確認した文面・掲載内容がStoreへ送信されます。却下した場合は送信しません。

Targetを`main`にして手動作成した下書きは、最初の検出時のSHAへ固定します。手元で確認したコミットからmainが進んでいる可能性があるため、通常はサマリーのリンクを使ってください。既存タグを選んだ場合は実際のタグの解決先を採用し、そのSHAの保存済み正式ビルドを要求します。

状態コメント`mon-release`には添付したrun・attempt・artifact IDを保持します。来歴の証明にはGitHub attestationを使います。ノートの編集は可能ですが、対象SHAやタグ、添付したバイナリは途中で差し替えません。Windows EXEの未署名や、実機確認・ライセンス審査等の未確認項目を、CI成功だけで確認済みとしません。

### 対象の候補を変えるときは下書きを作り直す

下書きの`target_commitish`を別のSHAへPATCHしても、対象は変わりません。本文末尾の状態コメント`<!-- mon-release:... -->`の`sourceSha`が添付した候補を指し、controllerは違う候補への差し替えを「draft source changed; create a new draft for a different candidate」で拒みます（`tools/mon_release.py`）。コミットを直して候補をやり直すときは、次の順で新しい下書きを作ります。下書きと添付の削除は、ユーザーの許可を得てから行います。

1. 新しいSHAで**Release candidate**を実行し、成功を確かめます。
2. 今の下書きの本文を取得し、状態コメントを除いた本文で、同じタグ・同じ名前（タイトル）の新しい下書きを作ります。
3. 古い下書きを削除します。添付が残っていれば一緒に消えます。
4. **Release draft controller**をmainで実行し、新しい下書きに候補の添付物がそろって（1.3.0では11件）添付され、状態コメントの`sourceSha`が新しい候補、`status`が`attached`になったことを確かめます。

同じ候補のまま本文だけを直すときは、取得した本文を元にPATCHで編集します。状態コメントは消しません。

## 失敗・試行・再実行

mainビルドに失敗した場合は原因を確認し、**Re-run failed jobs**で該当検査・生成を再開します。成功済みの同一SHAの候補は通常の再実行で上書きしません。コード修正は新しいmainコミットで作成し、手元の確認もその成果物で行います。

添付の通信失敗はcontrollerの次回実行で再開します。同名・同サイズ・同SHAの添付物は省略し、欠けた物だけを追加します。異なる添付物や予期しない添付物がある場合は停止し、自動削除・上書きはしません。対象が公開済みになった場合も操作を停止します。

成果物の不足・期限切れ・SHA不一致では下書きの添付を停止します。最新mainや別runへの自動切替、リリース時の再ビルドは行いません。新しい候補でやり直す場合は、明示的に新しいmainビルドと手元の確認から進めます。公開済みタグ・バイナリの修正は新しい版にします。

Store送信の中断は[Store更新の再開](devsecops.md#store更新の有効化と再開)に従います。定期処理は既存の提出IDの状態だけを照会し、`PendingCommit`でも送信を再開しません。再送信には対象IDを指定した手動実行と承認が必要です。

## 削減効果の見積もり

2026-11-13の調査値を基準にした計画上の予測です。下記は同じrunner・依存キャッシュ条件でのCI比較を完了した実測値ではありません。コンパイル時間とテスト実行時間を分けて評価します。

| 対象 | 変更前の調査値 | 変更後の目安 | 短縮の目安 |
| --- | ---: | ---: | ---: |
| 通常macOSのnativeステップ | 25.2分 | 20〜23分 | 2.2〜5.2分、9〜21% |
| 通常Windowsのnativeステップ | 14.8分 | 10〜12分 | 2.8〜4.8分、19〜32% |
| 全件macOSのnativeステップ | 36.7分 | 30〜35分 | 1.7〜6.7分、5〜18% |
| 全件Windowsのnativeステップ | 58.8分 | 50〜56分 | 2.8〜8.8分、5〜15% |
| Release下書きへの添付 | 約91分の検査・生成を含む旧フロー | 添付1〜5分＋検出待ち | 検査・生成はmainへ移動 |

テスト実行部分だけでは15〜30%削減を予測します。0件doctestの追加コンパイルは調査時に各OS約136秒でした。バックアップの入力生成共有、重複する成功復元と障害注入行列の削減の根拠は[残す保証の対応表](testing.md#重複削減と残す保証)に記載します。

新しいmain全体は全件検証と正式パッケージ生成を含むため、約60〜80分を粗い目安とします。旧mainの通常検証と単純比較しません。旧リリースの約91分が総CI時間からそのまま消えるわけではありません。日次の重複停止・公開時の重複検査停止・PRの範囲別実行で、不要な実行回数も減らします。

導入後は各OSで通常／全件を同じrunner・キャッシュ条件で各1回比較し、計測ノイズが大きい場合だけ追加します。`rust-tests-*`のコンパイルと実行の内訳、Windows準備・パッケージ生成の内訳、公開までの待ち時間を確認します。

この変更のローカル確認では、macOSでバックアップ162件（実行約63.5秒、コンパイル約419秒）と再確認・障害回復87件（実行約94.6秒、コンパイル約0.5秒）が成功しました。ビルドキャッシュ条件が異なるため、これらから上表の削減率を実測済みとは扱いません。Windows・署名公証・Actions上の全件所要時間は導入後の確認です。
