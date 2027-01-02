---
type: "Guide"
title: "テストと任意の品質評価"
description: "共通・OS別の検査コマンド、Rustテストと品質評価の使い分け。"
tags: ["testing", "evaluation", "maintenance"]
status: "stable"
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/15cf879bd48bf9e77eba3ee17a6aa8633a06da6e/tools/mon_ci_cache.py"
  - resource: "https://github.com/s-kodani/minuteson/blob/0648448fa12d6997d9611c34d4a65a1d6a53727f/Makefile"
  - resource: "https://github.com/s-kodani/minuteson/blob/0648448fa12d6997d9611c34d4a65a1d6a53727f/tools/mon_ci_native_tests.py"
  - resource: "https://github.com/s-kodani/minuteson/blob/0648448fa12d6997d9611c34d4a65a1d6a53727f/tools/rust-test-suites.json"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/.github/workflows/desktop-platform-build.yml"
  - resource: "https://github.com/s-kodani/minuteson/blob/744afeca545faf1ef75f1f34feffa3228f76d274/tools/mon_llama_runtime_check.py"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/docs/verification/rust-test-efficiency-2026-10-09.md"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/evaluation/README.md"
  - resource: "https://github.com/s-kodani/minuteson/blob/130c3902eea205bc0ca599c9da45635bb8974ede/tools/mon_docs.py"
---

# テストと任意の品質評価

## セキュリティと文書の検査

`make check-docs`と`make check-security`を実行します。`make check-docs`には固定版の[lychee](devsecops.md#文書のリンク検査)が必要です。準備、検査範囲、例外とCI判定は[DevSecOps運用](devsecops.md)、PRからの流れは[開発フロー](development-workflow.md)を参照してください。

## 通常の検査

リポジトリルートで実行します。画面の検査には`npm ci --prefix app`が必要です。

```sh
python3 -m unittest discover -s tests -v
python3 tools/mon_contracts.py --check
python3 tools/mon_model_catalog.py --check
npm --prefix app run check:contracts
npm --prefix app run build
npm --prefix app test
cargo test --workspace --exclude mon-desktop --locked --lib
cargo fmt --all --check
```

契約やモデルカタログを変更した場合は対応する生成コマンドを実行し、生成済みファイルの差分もレビューします。`--check`は生成物を更新しません。`mon_contracts.py --check`は、ネイティブが送るイベント名と画面が受けるイベント名の片方だけが変わっていないことも確かめます。名前を変数で渡す中継は、理由を添えて同じファイルの一覧に載せます。OS別の構築条件と検査範囲は[CI定義](../../.github/workflows/desktop-platform-build.yml)にあります。

## 単一WAV録音と旧音声の救出

録音の変更では、共通ミキサーの入力順序・区間別平均・未受信と取得済み無音の区別、単一WAVの所有予約・確定範囲・アプリ側のPCMハッシュ照合、停止と中断後の修復を確認します。Windows保存ワーカーで毎ブロックの読戻しを省略しても、書込み・同期・管理ファイル公開の失敗を見逃さず、公開PCMの不一致をアプリ側が検出して未検証範囲を受理しないことを検査します。macOS保存ワーカーの読戻し検査は維持します。同期保存の停止や片入力の処理待ちが、受理済みPCMを追い越す確定を起こさないことを検査します。取り込みと5秒テストのWAV出力、旧CAF・FLAC・取り込みmanifestの救出、バックアップ往復も変更境界として確認します。

```sh
cargo test -p mon-core --locked --lib capture::wav
make check-single-wav
```

`make check-single-wav`はmacOSのネイティブ検査バンドルを構築し、SwiftがRust側の所有ディレクトリへ実際に作成したWAV・実体予約・チェックポイントを、そのままアプリ側で公開・再読込みする検査です。ファイルをコピーすると実体予約が変わるため、同じ実体を使います。Core Audioのデコーダーを使う取り込み検査にはAppleの音声サービスへアクセスできる実行環境が必要です。

既存のCAF・raw-prefix連携は旧音声の救出と測定用fixtureの回帰検査として維持します。Windowsは同じ共通Rust検査とネイティブCTestを実行し、各OSの実録音・Bluetooth切替・1.0.7からの更新確認は別の実機結果として記録します。合成入力の成功を、統合後の正式配布物や実機確認の完了へ読み替えません。

## テストの再現性

画面・IPC・ファイルの準備は、表示状態・要求の受付・完了通知を待ちます。「一定時間待てば完了している」という前提を置きません。ブラウザーの時間経過は共通ランナーで導入した`page.clock`を使い、`runFor`で必要なタイマーを進めます。正確な期限の前後を検査する場合は`pauseAt`で時計を止め、同じ仮想時計から時刻を読みます。Node側の実時間とブラウザー側の時刻を比較しません。

| 境界 | 通常テストで制御する入力 | 保持する検証 |
| --- | --- | --- |
| アプリの更新 | 更新状態の合成IPC、実際のTauri CLI署名と独立検証、処理開始と更新の排他 | 取得進捗、取得失敗の再試行、署名・公開鍵・版数不一致、正常終了経路、作業中の適用拒否。実機更新は別途確認 |
| 入力の状態の鮮度 | リーダー単位の時計とファイル更新時刻 | 所有、版、取得世代、期限切れ。同じ報告の再読込みによる鮮度回復を認めない |
| 入力レベル・保存診断の経過 | 保持した時刻またはリーダーの時計を明示的に進める | 同じheartbeatやmtimeの書換えを新しい入力・保存完了として扱わない |
| ファイルの更新時刻の変化 | `mon_native::test_support::rewrite_with_distinct_modified`で書き直し、更新時刻を元の2秒後へ確実にずらす（macOSでは作成時刻より前へ戻すと作成時刻も戻るため、前へはずらさない） | 同じ内容・同じ長さの書き直しを更新時刻だけで検出する経路。待機（sleep）で時刻を進めない |
| 保守処理の待機期限 | 経過時間を注入し、期限前と期限到達を選ぶ | 履歴書込み中の拒否、予約の解放、取消・panic時の保護 |
| ログキューの飽和 | 満杯のチャネルを作り、保持した要素と破棄件数を読む | 先頭を上書きせず、追加書込み・照会を待機させない |
| Pythonの取得・評価 | 取得期限の仮想時刻、評価用子プロセスの入力パイプによる握手 | 所有する子だけの停止・回収、評価成果物の内容と出所。RSS採取の偶然のタイミングに依存しない |

実際のプロセス、OSのファイルロック、署名、永続化、curlによる取得等が検証対象のテストは、その境界をモックで消しません。専用の一時領域と握手を使い、無限待ちを防ぐ上限を付けます。録音機器・実モデル等の専用条件は既存のignored条件に従い、未実施を成功と記録しません。乱数を期待値に用いる場合はseedを固定し、UUIDは独立した識別子として扱います。

テストが作る一時フォルダー・ファイルは、成功・失敗にかかわらず`tempfile`の破棄で削除します。Windowsでは開いたSQLite接続があるとフォルダーを削除できず、`TempDir`の破棄はエラーを報告せずに残します。構造体では`TempDir`のフィールドを`Storage`等より後に置き（フィールドは宣言順に破棄）、組を返す補助関数では`TempDir`を先頭にします（束縛した変数は宣言の逆順に破棄）。DBを開く作業スレッドを使う場合は、破棄時に終了を待ちます。

Windowsでは、一時フォルダーの権限の継承が端末ごとに異なります。ファイルの所有者・権限を検査する本番コード（`mon_native::fs::Metadata::mode`）は、利用者・SYSTEM・Administrators以外の許可が1つでもあるファイルを非公開と見なしません。開発機がプロフィールのフォルダーへ独自のグループ（サンドボックス用のアカウントなど）を追加していると、一時フォルダーのファイルがこの検査で不合格になります。テストがUnixで`0o600`を設定しているのと同様に、Windowsでは`mon_native::windows_files::set_private`で非公開にします。権限の継承に任せません。

Windowsでシンボリックリンクを作る権限（開発者モードまたは管理者）がない端末では、リンクを作るテストは`unittest`のskipとして理由を表示します（`WinError 1314`だけが対象です）。CIのLinux・macOSではリンクを作れるため、必ず実行します。

失敗時は期待値と実際の値・エラーを記録します。再試行で初回の失敗を隠したり、検査条件を弱めたり、skipへ移したりしません。ブラウザーの診断再実行も、初回の非ゼロ終了と結果を保持します。

## 議事録ランタイムの実資材検証

Desktopの`full`では、Windows x64とmacOSで固定カタログのQwen 3 4B Q4とQwen 3.5 4B Q4を実際に読み込みます。合成JSON入力を使い、起動したばかりのworkerでの1要求（直接実行）と、常駐workerの連続3要求について、出力内容・プロトコル完了・モデルデータとworkerのSHAを確認します。2モデルは旧ランタイムを使っていた系列の代表であり、全量子化・全容量や実会議の議事録品質を評価する検査ではありません。

```sh
# OS別のランタイム・workerを準備した後で実行します。
python3 tools/mon_llama_runtime_check.py --report output/rust-tests/llama-runtime-local.json
# macOSのMetalを実際に利用できる端末での追加検証
python3 tools/mon_llama_runtime_check.py --metal --report output/rust-tests/llama-runtime-metal.json
```

macOSの準備には`python3 tools/mon_inference_runtime.py`、Windowsの準備には[Windowsビルド手順](build-windows.md)を使います。通常の検査はCPUを使い、Metalの追加検査はGPUへのレイヤー配置をログでも要求します。実マイク・利用中DB・会議音声は使用しません。固定資材の取得には数GiBのネットワーク・空き容量が必要です。`--models-dir`で同じIDの`.gguf`を渡す場合も容量とSHAを照合します。

固定資材の取得（`tools/mon_windows_parity_assets.py`の`acquire`）は、名前の解決失敗・接続の切断・タイムアウト・HTTP 408/425/429/5xxに限り、5秒・15秒・45秒の待ちを置いて最大3回再試行します。再試行は最初からの取得で、失敗した試行の受信量も同じ予算と台帳に数えます。チェックサム・サイズ・予算超過、HTTPSでないURL、証明書の検証失敗、その他の4xxとローカルのI/O失敗は再試行しません。

専用の`.cache/llama-runtime-check`へ取得するモデルデータはActionsのキャッシュと成果物へアップロードしません。2モデルの合計は約4.88 GiBで、初回取得と推論の時間を分けて確認します。同じ代表モデルの準備中は、同一archiveを開いたまま照合・展開を共有します。取り出す各ファイルのサイズ・SHA検査は省略せず、次のモデルではarchiveを再照合します。

JSONには既存の`directSeconds`・`residentThreeRequestsSeconds`に加え、`preparationSeconds`、取得・照合・展開・直接実行・常駐実行の`phaseSeconds`、モデルごとの`totalSeconds`、検査全体の`runTotalSeconds`を記録します。取得には台帳更新などの小さな付随処理もあり、その時間は`acquisitionOverhead`です。`preparationSeconds`は準備全体の時間なので、内訳の`phaseSeconds`へ重ねて加算しません。途中失敗やtimeoutでも、それまでの結果、失敗した`stage`、終了状態を保存します。workerやcatalogを読めない初期段階の失敗は`choice: null`の記録となります。

手動fullはJSONの実行記録・ビルド証跡・時間計測と診断を残します。Release candidateでは、同じ検証jobで作成した配布物も保存します。

## 通常・重い検証・全件の使い分け

Rustランナーの`--suite quick|heavy|full|helper`で実行範囲を選びます。省略時は従来どおり全件です。日常の変更後確認には`quick`を使い、配布物の作成や大容量・多数の中断地点・履歴世代上限を調べる検証は`heavy`で実行します。`full`は両方を実行します。通常側の成功を全件成功とは扱いません。`helper`はWindowsの録音ヘルパーだけを前提にするheavyのテストで、後述の[録音ヘルパーだけで動く結合テスト](#録音ヘルパーだけで動く結合テスト)を指します。

分類の正本は[スイート定義](../../tools/rust-test-suites.json)です。通常の保存・削除・同意と一覧の検査、音声削除の基本完了、現行バックアップ形式の往復、登録音声の保持、完了音声クリーンアップの基本検証は通常側に残します。旧版で移動済みの保存先やWALの互換性、FLAC作業領域の再開、複数世代の再確認、各SQL段階での破損・取消・SIGKILLの組合せと、`mon-media`の4時間分の合成raw-prefix、256件の上限のモデル本体の削除テスト（macOSで約260秒）は重い側で確認します。文字列だけを扱う履歴上限の検査は通常側です。macOSでだけ実行していた共通コードのテストをWindowsへ広げた際（#296）、Windowsで1件10秒以上かかる削除・移設の17件と、偽ワーカーを`mon-test-worker`に置き換えた推論・解析の流れの99件を重い側へ移しました（macOSでも重い側で実行します）。定義に一致しない新しい通常テストは`quick`に入ります。重いモジュールへの追加はそのモジュールと同じ分類になります（`windows_integration_tests`に追加したテストは、スイート定義に`helperOnly`で載せるまで、資材が要るテストとして夜間・候補でだけ実行します）。分類はMacとWindowsで共通ですが、OS条件により存在するテストは異なります。

PRは変更範囲に応じて通常スイートを実行します。mainのコード変更では両OSのquick全体、全ブラウザーと別実行の全セキュリティ検査を行います。夜間は同じSHAでネイティブとセキュリティを全件検査します。文書だけのPR・main更新では文書と秘密情報などを検査します。PRのネイティブのquickも、全ライブラリのテストを実行します。[開発フロー](development-workflow.md)が実行条件の正本です。

Windows全件CIは同じrunner内で「資材準備→native全件・実モデル→正式unsigned EXEとDPI検査→MSIXとDPI検査」の順に実行します。mainは`build_release: true`で正式配布物を保存します。手動の診断用fullでは正式EXEの代わりにQAインストーラーを検証し、バイナリを配布しません。資材の照合・各フレーバーの本体リンク・ビルド証跡は維持します。

CIのRustテストは`--lib`相当だけをコンパイル・実行します。0件のバイナリテストとdoctestの追加コンパイルを省略し、実アプリのリンクは最終パッケージで確認します。手動CLIの`--all-targets`は必要な診断用に残します。パッケージ生成や全件CIの成功を実機確認・配布条件の承認とは扱いません。

CIと手元のネイティブ検査（`tools/mon_ci_native_tests.py`）は、ワークスペースの全ライブラリを1回の`cargo test --workspace --lib --no-run`でまとめてビルドし、同じ対象を[cargo-nextest](https://nexte.st/)で実行します。まとめてビルドすると依存のfeatureが統合され、各クレート自身のテストでもdev-dependenciesが指定する`test-support`が有効になります。製品のビルドはdev-dependenciesを含めないため変わりません。nextestはテストごとに別のプロセスを使い、実行ファイルをまたいで同時に実行します。そのため、プロセス内で一度だけ作る共有物はテストごとに作り直します。

quick・heavy・helperはスイート定義から作ったfiltersetで選び、実行前にnextestの一覧が定義どおりの選択になることを確かめます。ライブラリのテスト対象が必ず1つあるパッケージは、デスクトップと`mon-storage`・`mon-startup`・`mon-processing`・`mon-history`・`mon-model-download`・`mon-data-operations`・`mon-recording`・`mon-integration-tests`・`mon-test-worker`で、欠けている場合は実行しません（`tools/mon_ci_native_tests.py`の`DEDICATED_PACKAGES`）。スイート定義に`name`で載せたテスト名は、OSを問わずソースにあることも確かめ、ないものがあれば名前を示して失敗します。改名・削除したテストの行が残ると、分類が黙って外れるためです。1件の失敗では打ち切らず、失敗の自動再試行は行いません。長時間のテストは[nextestの設定](../../.config/nextest.toml)で最初に開始します。Swiftのfixtureは、同じビルドからignoredの2件だけを実行します。

nextestは一覧と実行の前にもCargoのビルドを呼びますが、ビルドの手順の後は作り直さないのが正常です。テストの実行ファイルが書き換わった場合は、失敗にせず警告を表示し、時間のJSONの`rebuiltAfterBuild`に名前を残します。原因は`CARGO_LOG=cargo::compiler::fingerprint=info`を付けて同じCargoのコマンドを2回実行し、2回目の`stale:`の行で確かめます。ビルドスクリプトが監視するパスへ自分で書き込むと起きるため、`app/src-tauri/build.rs`は`permissions/`全体ではなく、手で管理する`permissions/application.toml`だけを読んで監視します。コンパイル中のマクロが`OUT_DIR`へ書いたファイルでも同じことが起きます。macOSでは`generate_context!`と`include_image!`がアイコンと`Info.plist`を書くため、この書き込みを作り直しの対象にしない`tauri-codegen` 2.7.4以上（[tauri#16318](https://github.com/tauri-apps/tauri/issues/16318)の修正）を使います。

手元で実行するには、先にcargo-nextestを入れます。[公式の配布済みバイナリ](https://nexte.st/docs/installation/pre-built-binaries/)を使うか、`cargo install --locked cargo-nextest --version 0.9.152`でビルドします。版は[nextestの設定](../../.config/nextest.toml)の`nextest-version`以上が必要で、CIの版は[DevSecOps運用](devsecops.md#検査ツールの固定と更新)のとおり固定します。

### 両OSで同じに動く偽のワーカーと補助関数

製品が起動するワーカー（議事録の生成・話者分離・文字起こしなど）の偽物は、シェルやPythonのスクリプトではなく、専用クレート`mon-test-worker`の実行ファイルで作ります。テストは`mon_test_worker::install`で、ビルドした実行ファイルを中身を変えずに製品が起動する名前（Windowsは`.exe`付き）にコピーし、隣の手順のファイル（実行ファイルの名前に`.steps`を足したもの。`mon_test_worker::steps_path`）に書いた手順（引数の記録・標準出力・標準エラー・終了コード・待機・目印ファイルの有無による分岐・PIDの書き出し・常駐など）を実行させます。本物のワーカーとのやり取りも手順で真似ます。常駐ランタイムのJSON行の要求には`op`ごとの手順で応答し（`Step::JsonLines`・`Step::Reply`）。議事録の生成モデルは、製品が書いたプロンプトとスキーマをテストの種類ごとに検査する`Step::MinutesModel`です。WindowsにシェルやPythonがなくても、両OSで同じRustのコードが動きます。

- 実行ファイルは書き換えません。書き換えたarm64の実行ファイルを並列の負荷の中ですぐ起動すると、macOSがSIGKILLで終了させることがあるためです。手順だけを`.steps`のファイルに書くので、実行ファイルを別の場所へコピー・改名する検査は、手順のファイルも一緒にコピーします（`mon_test_worker::copy_worker`）。実行ファイルのバイト列（大きさとSHA-256）は手順によらず同じで、常駐ランタイムの検査は`mon_test_worker::executable_bytes()`を使います。
- 実行ファイルは`cargo build -p mon-test-worker --locked`で作ります。ライブラリのテストのビルド（`--lib`）はバイナリを作らないため、`tools/mon_ci_native_tests.py`と`make build-rust-tests`・`make test-rust-focused`が先に実行します。`cargo test`や`cargo nextest`を直接使う場合は、先にこのコマンドを実行します。作っていないと、実行すべきコマンドを示してパニックします。
- 強制終了の検査には`mon_native::test_support`の`kill_self`（自分を`kill -9`相当で終了）、`kill_child`、`was_killed`（Unixはシグナル、Windowsは専用の終了コード）を使います。
- シンボリックリンクは`mon_native::test_support::symlink`で作ります。Windowsは作成に権限（開発者モードか管理者）が要ります。GitHubのrunnerでは作れ、CI（環境変数`CI`あり）では権限がないと失敗します。権限のない手元の端末では、ディレクトリはジャンクションで代用し、ファイルのリンクが要るテストは理由を表示して中断します。
- 書き直しを更新時刻の変化で検出するテストは、`mon_native::test_support::rewrite_with_distinct_modified`（`crates/mon-native/src/test_support.rs`）で書き直します。Windows（NTFS）の更新時刻はシステム時刻の刻み（およそ1〜15.6 ms）でしか進まないため、作った直後に同じ内容・同じ長さで書き直すと、更新時刻が変わらないことがあります（2000回中110回）。この補助関数は更新時刻を元より前にずらして、変わったことを確かめます。sleepで待ちません（#405）。
- `test-support`の機能は`dev-dependencies`からだけ有効にします。製品のビルドには入りません。

`--timings-json`を指定すると、ビルドと実行の時間のJSON、Cargo timings、テストごとの時間を含むJUnit（`junit/tests.xml`、Swiftのfixtureは`junit/swift.xml`）を同じフォルダーに残します。CIでは各OSの`rust-tests-<OS>`成果物で確認できます。

実モデル・実機・専用連携を必要とする既存のignoredテストは、各テストの条件を満たした専用コマンドで呼び出します。`full`でもignoredのテストは実行しません。例外は、macOSのCIが`--swift-fixture`で実行する、Swiftのテストが作る資材を使う2件だけです（`tools/mon_ci_native_tests.py`の`SWIFT_FIXTURES`）。環境変数や資材が要るテストの手順の一部は、[資材を用意して手元で実行するテスト](#資材を用意して手元で実行するテスト)にあります。

## 重複削減と残す保証

本番実装・SQLiteのFULL/WAL・fsync・ハッシュ照合・debug assertionsは変更しません。削減するのは重複する準備や同じ経路の組合せです。

| 削減するケース・準備 | 残す保証と確認先 |
| --- | --- |
| 下位の`restore_publication_new_explicit_batch_adds_again_without_duplicating_global_terms` | 上位の`restore_operation_exact_confirm_adds_and_replays_same_batch_after_source_moves_but_explicit_new_selection_adds_another_batch`で別バッチの追加・同一バッチの再実行・語彙追加0件・重複なし・既存競合語の保持を検証 |
| 容量再確認テストの末尾の成功復元 | 容量不足の拒否・対象不変・refresh後の容量根拠を維持。refreshから成功までの経路はグローバル語彙再確認テストで保持 |
| 声の人物台帳変更テストの末尾の成功復元 | 拒否・対象不変・同じバッチと新しい確認IDを維持。成功経路は同じ上位の再確認テストで保持 |
| operations／publicationのテストごとの重いソース生成 | 各fixtureに`OnceLock<Vec<u8>>`で不変のバックアップだけを共有。実APIで一度生成し、元の一時領域を破棄。archive・復元DB・書き込み先はテストごとに独立 |
| モデル削除更新のSIGKILL 10組→7組 | pendingの全5地点、completedのcommit直前・直後を維持 |
| 会議削除更新の取消／panic 8組→5組 | 全4地点の取消とcommit直前のpanicを維持。commit後のpanicは独立テストで維持 |
| 会議削除更新の通常／reserved root SIGKILL 10組→7組 | 通常の全5地点、reserved rootのcommit直前・直後を維持 |

音声・モデル・会議それぞれの32世代上限は独立実装のため残します。実データ保持、パス／内容の改ざん、既知の不具合回帰、不完全な取り込みや失敗状態の保持も削除しません。所要時間の削減予測と計測条件は[開発フローの見積もり](development-workflow.md#削減効果の見積もり)を参照してください。

## CIのキャッシュ

CIはnpm・検査用pip依存、Playwrightのブラウザー、Rustの依存を再利用します。チェックアウトごとの更新時刻で再ビルドされるワークスペース出力はRust依存キャッシュに追加しません。通常CIは既存のキーを維持し、全件用はリリース依存も保存できる別キーを使います。全件用に完全一致しない場合だけ既存の依存キャッシュも復元し、完全一致時の二重転送を避けます。

ネイティブ中間資材はWindows runtime/workers、Windows capture、macOS Swift/FFI、macOS workersの4コンポーネントでキーを分けます。macOS workersは`.cache/inference-runtime/intermediates`と固定ソースの`downloads`だけを保存し、復元後もCMakeのconfigure/buildを実行します。同一入力のソースを再コピー・再patchして更新時刻を変えず、署名・組立・SHA検査は別の一時packageで毎回実行してから配置を置き換えます。失敗時は既存packageを保持します。

SwiftのCodeQL検査ではRust FFIの依存だけを再利用し、解析対象のSwiftコードは毎回ビルドします。配布用パッケージ、署名状態、インストーラー、モデルデータ、会議データはキャッシュ対象に含めません。

ネイティブ中間資材は[入力定義](../../tools/mon_ci_cache.py)の関連ソース・設定・固定資材定義と、OS・アーキテクチャ・ランナーイメージ・実使用のcompiler／SDK・ビルドフラグを照合した完全一致キーで復元します。macOS workerのcompilerとSDKは、実際のビルドに使うclean環境から調べ、Swift用のXcode選択と同一とは仮定しません。別の入力へ広く一致させる復元キーは使いません。復元後も通常のビルド・固定SHA照合・全件検査を実行します。

共有するビルド・ブラウザーキャッシュは、任意のソース指定がないmainのpush・日次・手動実行が成功した場合だけ保存します。PRとリリース検証は復元のみです。初回とキャッシュ復元時の所要時間を区別し、Actionsのキャッシュ命中表示とRust時間診断で確認します。キャッシュ未作成時や入力変更後の短縮は保証しません。

Windowsの全件実行では、上記の中間資材とは別に未署名の推論ランタイムを再利用します。保存するのは、mainのRelease candidateと夜間の全件検証（定期実行・手動実行）です。Windowsジョブがランタイムを新しくビルドし、全件検証が成功した場合に、共通の[保存ワークフロー](../../.github/workflows/windows-runtime-cache.yml)の専用ジョブが、同じ実行で受け取ったアーカイブに来歴証明を作ってキャッシュへ保存します。PR、フォーク、main以外のブランチでは発行しません。失敗したジョブだけを再実行した場合、保存ワークフローは同じ実行の全attemptの成果物（`windows-runtime-cache-input-<attempt>`）を探し、同じキーなら最新のattemptのアーカイブを使い、異なるキーが混ざれば何も保存せず失敗します。

利用側は、署名元がmainの保存ワークフローであること、呼び出し元と実行イベントがRelease candidateの手動実行か夜間の定期実行・手動実行であること、リポジトリID、アーカイブのSHA-256と内部のレシピキーを照合し、一時ディレクトリでランタイムの検査を通してから配置します。未命中または照合失敗時は通常どおりビルドします。同一ジョブの準備レシート、配布用の署名・SBOM・来歴の検査も各工程で実行します。

レシピのキーにはランナーイメージの版も含むため、ランタイムの入力やイメージが変わった後は一度ビルドします。同じ実行のどれかの検証ジョブが失敗した場合は保存しません。失敗ジョブだけの再実行でWindowsジョブを再実行しなかった場合も保存せず、次に成功した実行で保存します。

PRブランチで全件実行を測る場合は、`gh workflow run desktop-platform-build.yml --ref <PRブランチ> -f suite=full`を使います。同じブランチとランナーイメージで、対応するレシピをmainの夜間の全件検証かRelease candidateが保存する前後を比較します。Windowsの`Prepare Windows resources before native validation`と`Restore the attested Windows runtime archive`の秒数を比較し、ログの`Windows runtime preparation: built`または`verified`で実際に通った経路を確認します。Defenderの走査の除外とDev Driveは採用していません。GitHubのホスト型の`windows-2022`ランナーはDefenderのリアルタイム保護が無効で、Dev Driveの機能もないため、効果がありません（[2026-12-06の夜間の実行](https://github.com/s-kodani/minuteson/actions/runs/47585927027)で確認）。

Windowsの全件ジョブは、初回のビルドと全件検査・QAインストーラー・MSIX作成に最大180分を確保します。通常ジョブとmacOSの上限は120分です。

## 手元のRustテスト

手元の実行もCIと同じ分け方と選び方にします。ワークスペースの全ライブラリを[ネイティブ検査](../../tools/mon_ci_native_tests.py)からcargo-nextestで実行します。先にcargo-nextestを入れます。[公式の配布済みバイナリ](https://nexte.st/docs/installation/pre-built-binaries/)を使うか、`cargo install --locked cargo-nextest --version 0.9.152`でビルドします。必要な版は[nextestの設定](../../.config/nextest.toml)の`nextest-version`以上で、CIの版の固定は[DevSecOps運用](devsecops.md#検査ツールの固定と更新)にあります。ない場合、ネイティブ検査はビルドの前に失敗します。

```sh
make test-rust-quick
make test-rust-heavy
make test-rust
make test-rust-focused RUST_TEST_FILTER=recording_segments::tests
make build-rust-tests
```

| ターゲット | 実行する内容 |
| --- | --- |
| `test-rust-quick` | ワークスペースの全ライブラリのquick。bin・統合検査とデスクトップのdoc testを含む。4時間分の合成テストはheavyなので含まない |
| `test-rust-heavy` | ワークスペースの全ライブラリのheavy |
| `test-rust` | ワークスペースの全ライブラリの全件。bin・統合検査とデスクトップのdoc testを含む |
| `test-rust-focused` | ワークスペースの全ライブラリから、名前に`RUST_TEST_FILTER`を含むテスト。一致するテストが0件なら失敗する |
| `build-rust-tests` | ワークスペースのテストのビルドだけ |

クレートを指定した重点実行には`cargo nextest run --locked -p <パッケージ> --lib <テスト名>`を使います。ignoredのテストは、専用のMakeターゲットか`cargo nextest run --locked -p <パッケージ> --lib --run-ignored only --no-tests=fail <テスト名>`で呼び出します。失敗の自動再試行は行いません。

ビルド先はCargo標準の`app/src-tauri/target`で、通常の`cargo`のコマンドと共有します。同時に走る`cargo`のビルドはCargoのロックで順番を待ちますが、テストの実行中は排他しません。同じチェックアウトでテストを実行している間は、別のビルドを重ねないでください。

ビルド先の容量には自動の上限がなく、開始前の空き容量の確認もありません。`du -sh app/src-tauri/target`で確認し、`cargo clean`で整理します。`cargo clean`はすべてのビルド成果物を削除するため、次回は最初からビルドします。以前のランナーが使った`.cache/rust-tests`と`.cache/rust-tests.lock`は使わないため、残っていれば削除できます。

`make test-rust-quick`は、環境変数`TAURI_CONFIG`がない場合に配布用リソースの準備を無効にする値を設定します。ほかのMakeターゲット、直接の`cargo`、`tauri dev`はこの値を設定しません。同じビルド先で`TAURI_CONFIG`の有無や値を切り替えると、`mon-desktop`が作り直されます。続けて実行する場合は同じ値を環境変数に設定してください。

macOSで`make test-rust-heavy`や`make test-rust`（全件）を実行するときは、先に`app/build-macos.sh`で配布資材を作ります。画面、依存通知文、推論ワーカー、録音ヘルパー、話者分離のヘルパーが対象です（[macOSのビルド](build-macos.md)）。資材がないと、`mon-desktop`のbuild.rsが[`tauri.macos.conf.json`](../../app/src-tauri/tauri.macos.conf.json)のリソース（`probes/diarization-helper/.build/mon-diarization-helper`など）を見つけられず、ビルドで失敗します。`make test-rust-quick`は上の`TAURI_CONFIG`でリソースを無効にするため、この準備は要りません。

`make check`はPython・Rust・画面・ブラウザー・Swift録音プローブ・専用連携をまとめて実行します。実マイク録音の品質評価とは別です。

## 推論ワーカーと話者分離ヘルパーのテスト

推論ワーカーのCTest（PCMの範囲、文字の復元、ワーカーとの取り決めとログの場所、発言の切り方）と、話者分離ヘルパーの検査（引数・WAV・RTTM）は、モデルなしで動きます。CTestは、llama.cppとsherpa-onnxの本体を作らず、固定した2つのヘッダー（`json.hpp`と`c-api.h`）だけで作れます。CIでは、macOSのdesktopのnativeジョブで実行します。PRでは、[`tools/mon_ci_scope.py`](../../tools/mon_ci_scope.py)の`WORKER_TEST_INPUTS`のファイルが変わった場合だけで、mainのpush・夜間・手動の実行では毎回実行します。Windowsだけの確認（`\\?\`付きの長いパスと、共有違反などのエラー番号）はCIで実行しないため、ログの保存処理を変えたときはWindowsで実行します。

```sh
make check-diarization-helper
python3 tools/mon_windows_capture_dependencies.py  # json.hpp を .cache/windows-capture-headers に置く
# c-api.h は、推論ワーカーをビルドすると .cache/inference-runtime/downloads にできる
cmake -S probes/inference-worker -B output/worker-tests/build -DCMAKE_BUILD_TYPE=Release \
  -DMON_JSON_INCLUDE_DIR="$PWD/.cache/windows-capture-headers" \
  -DMON_SHERPA_INCLUDE_DIR="$PWD/.cache/inference-runtime/downloads"
cmake --build output/worker-tests/build
ctest --test-dir output/worker-tests/build --output-on-failure --no-tests=error
```

ヘッダーの場所を指定しないと、CMakeは取り決めと発言の切り方のテストを作りません。5件が実行されたことを確かめます。

## Windowsのネイティブ検査

通常側はQAビルドなしで実行できます。`TAURI_CONFIG`で配布用リソースの準備を無効化し、bin・統合検査とデスクトップのdoc testも含める場合は`--all-targets`を指定します。共有クレートを含むワークスペース全体を、1回のコマンドで確認します。

cargo-nextestが必要です（[入れ方](#通常重い検証全件の使い分け)）。同時に実行するテスト数は`--threads`で指定します。省略時はCPU数で、CIの通常側は`--threads 8`です。

```powershell
$env:TAURI_CONFIG = '{"bundle":{"resources":null,"externalBin":null,"active":false}}'
python tools/mon_ci_native_tests.py --suite quick --all-targets
```

この例で設定した`TAURI_CONFIG`は通常検証用です。QAビルドへ進む前に`Remove-Item Env:TAURI_CONFIG`で解除します。もともと設定があった場合はその値へ戻してください。

重い側・全件では録音ヘルパーと推論ランタイムを先に準備します。QAインストーラーは必須ではなく、リポジトリルートから次の準備コマンドだけでも実行できます。[QAビルド](build-windows.md)も同じ準備を利用します。引数なしの既存コマンドはワークスペースのライブラリ全件、`--all-targets`付きはその他のテスト対象も含みます。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File app/prepare-windows.ps1
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
ctest --test-dir probes/windows-capture/build -C Release --output-on-failure --no-tests=error
python tools/mon_ci_native_tests.py --suite heavy
python tools/mon_ci_native_tests.py --suite full --all-targets
```

準備をせずに重い側の`windows_integration_tests`と`capture_test`を実行すると、`probes/windows-capture/build/Release/mon-windows-capture.exe`または`Windows推論ランタイムをビルドしてください`というエラーで失敗します。CIの全件実行は必ず準備してから実行するため、この失敗を省略（skip）には変えません。手元で実行できない場合は、上の準備コマンドを実行するか、通常側（`--suite quick`）だけを実行し、重い側を未実施として記録します。準備は初回に推論ランタイムをビルドするため時間がかかります。成果物は`.cache/`・`probes/windows-capture/build/`・`app/src-tauri/binaries/`・`app/dist/`にあり、いずれもGitの管理対象外です。

Windows専用のリンク・実行結果はWindows上で取得します。Macでのクロスターゲット型検査をWASAPI・実画面・インストーラーの合格にしません。

PC音声の取得待ち上限では、合成COM入力で合成後の出力キューと取得側の共有キューを実際の20秒上限まで満たし、受理済み全フレームの波形が重複・欠落なく排出されることを確認します。出力キュー満杯時の停止と末尾保持、未採用入力の取消による待機解除、待機中の保存失敗が入力復旧として隠されないことも検査します。

Windowsの通常検証でも、固定ヘッダーと録音ヘルパーだけを構築してCTestを実行します（PRでは録音に関わる変更があるときだけで、mainのpush・夜間・手動の実行では毎回実行します）。推論ランタイムやインストーラーの準備を必要とせず、同IDでのBluetooth再接続、停止・解放待ちと正常出力の継続、共有キュー上限、現在の`Lane + WavInput + LiveWav`による反復復帰を必須にします。遅延PCMの全フレーム・波形、元時刻と補正時刻、保存済み範囲の不変、停止後の所有解放を確認し、不正なPCM・連番・保存失敗の検査を省略しません。旧RawSegments経路の成功だけで通常録音の回帰を合格にしません。

実機では、自動選択とBluetoothマイク固定指定のそれぞれで、短い受信途絶、切断・同IDでの再接続、PC出力も同時に変わる操作を繰り返します。録音がユーザーの停止まで継続し、取得できた音声・欠損区間と停止後の保存が一致することを確認します。合成COMやWAVの自動検査は、特定機種・ドライバーでの実機結果とは区別します。

### 録音ヘルパーだけで動く結合テスト

重い側のうち、ビルド済みの録音ヘルパー（`probes/windows-capture/build/Release/mon-windows-capture.exe`）だけを前提にするテストは、`--suite helper`で単独に実行できます。合成モードで一時フォルダーに録音し、保存・回復・再生・バックアップまでを確かめるテストで、推論ランタイム・モデル一覧・同梱の資源・外部のフィクスチャは使いません。対象は`windows_integration_tests`と`capture_test`の一部で、[スイート定義](../../tools/rust-test-suites.json)で`helperOnly: true`を付けた名前です。`windows_integration_tests::windows_bundled_model_catalog_is_complete_and_target_bound`（同梱の資源が要る）と、ignoredの実モデル・QA・外部フィクスチャのテストは含みません。

PRでは、録音に関わるファイルを変更した場合だけ、Windowsのdesktopのnativeジョブで、録音ヘルパーのCMakeビルドとCTestの後に実行します。quickと同じ`TAURI_CONFIG`で実行するため、quickがビルドしたテストの実行ファイルを使い回し、資源の準備（`app/prepare-windows.ps1`）はしません。対象のファイルは[`tools/mon_ci_scope.py`](../../tools/mon_ci_scope.py)の`CAPTURE_INTEGRATION_INPUTS`で、判定は`changes`ジョブの出力`capture_integration`です。変更の内容は[開発フロー](development-workflow.md#録音処理の変更で実行するwindowsの結合テスト)を参照してください。夜間・Release candidateの全件は、これらのテストも資源が要るテストも1回ずつ実行します。

手元では、録音ヘルパーをCMakeでビルドしたあとに、quickと同じ`TAURI_CONFIG`で`python tools/mon_ci_native_tests.py --suite helper`を実行します。スイート定義に載せたhelperの名前が、ビルドしたテストの一覧に存在しない場合は、実行前に失敗します。

## 資材を用意して手元で実行するテスト

次のテストはCIで実行しません。関係する処理を変えたときに、手元で個別に実行します。実際の会議の音声、利用中のアプリのデータ、マイクは使いません。

次の形で、表のテスト名を1つずつ指定します。環境変数のパスは絶対パスにします。`mon-desktop`のテストでは、配布用の資源を準備していない場合だけ、先に[通常側と同じ`TAURI_CONFIG`](#windowsのネイティブ検査)を設定します。

```sh
cargo nextest run --locked -p <パッケージ> --lib --run-ignored only --no-tests=fail --no-capture <テスト名>
```

### macOS

| テスト名（パッケージ） | 確かめること | 用意するもの |
| --- | --- | --- |
| `swift_generated_microphone_selection_status`（`mon-desktop`） | Swiftの録音ヘルパーが書いたマイクの選択結果を、アプリが読めること | なし。`make check-microphone-selection`で実行します。`make check`にも含みます |
| `packaged_macos_credits`（`mon-desktop`） | 実際の配布物のクレジット（依存・モデル・通知の本文）を読めること | `MON_PACKAGED_RESOURCES`に、[構築したアプリ](build-macos.md)の`Contents/Resources` |
| `real_metal_generation_pins_choice`（`mon-integration-tests`） | 実際のGPUで、試行の結果を最初の単位の前に保存し、再開で試行を繰り返さないこと | ほかにGPUを使っていないMac。`MON_LLAMA_COMPLETION`に外部の`llama-completion`、`MON_LLAMA_MODEL`にGGUFのモデル。2つと必要なライブラリを同じフォルダーに置きます。フォルダーごと一時フォルダーへ複製します |
| `real_sherpa_worker_commits_checked_tracks`（`mon-integration-tests`）、`real_sherpa_diarizes_converted_caf`（`mon-processing`） | 実際のモデルで話者分離を実行できること。前者は、候補を保存しても今の編集を変えないことも確かめます | `python3 tools/mon_inference_runtime.py`で作った推論ランタイム。`MON_SHERPA_CLI`・`MON_SHERPA_SEGMENTATION`・`MON_SHERPA_EMBEDDING`・`MON_SHERPA_RUNTIME_LIBRARY`に、sherpa-onnxの話者分離のCLI、区間分割と話者特徴量のモデル、C APIのライブラリ。`MON_SHERPA_INPUT_CAF`に、10秒以上の合成音声のCAF |

`real_metal_generation_pins_choice`は、外部の`llama-completion`を起動します。配布しているアプリは常駐ワーカーを使うため、その経路のMetalの確認には[議事録ランタイムの実資材検証](#議事録ランタイムの実資材検証)の`--metal`を使います。

### macOSとWindows

| テスト名（パッケージ） | 確かめること | 用意するもの |
| --- | --- | --- |
| `ffmpeg_mp3_variants`（`mon-desktop`） | FFmpegで作ったMP3（MPEG 1・2・2.5、VBR・CBR）の長さと波形が、FFmpegの復号結果と一致すること。途中で切れたファイルを拒否すること | `MON_IMPORT_FFMPEG`に、`libmp3lame`を含むFFmpeg |

### Windows

先に[資材の準備](#windowsのネイティブ検査)（`app/prepare-windows.ps1`）を実行します。パッケージは`mon-desktop`です。

| テスト名 | 確かめること | 用意するもの |
| --- | --- | --- |
| `windows_real_import_four_formats` | WAV・MP3・FLAC・AAC・ALACの取り込み、不正なファイルの拒否、取消、バックアップからの復元 | `python tools/mon_windows_audio_fixtures.py --ffmpeg <FFmpeg> --output <新しいフォルダー>`で作り、`MON_WINDOWS_IMPORT_FIXTURES`にそのフォルダー |
| `windows_four_hour_raw_prefix` | C++で書いた4時間分の旧形式の録音を、アプリが読めること | 新しい空のフォルダーを作り、`probes/windows-capture/build/Release/mon-windows-raw-commit-tests.exe --raw-four-hour-fixture <そのフォルダー>`を実行します（約460 MB）。`MON_WINDOWS_RAW_FIXTURE`にそのフォルダー |
| `windows_real_speaker_embedding` | 実際のモデルで、同じワーカーでの繰り返しと起動し直しの結果が同じになること | `python tools/mon_windows_parity_assets.py`でモデルを取得し、`MON_WINDOWS_PARITY_ASSETS`に`.cache/windows-parity/asset-index.json` |
| `windows_real_models_download` | 実際のモデルの取得・配置・導入確認・適用 | `MON_WINDOWS_INTEGRATION_ROOT`に、この検証専用の新しいフォルダー。既定では6モデルを取得します。取得済みの資材を使う場合は、`python tools/mon_windows_parity_assets.py --all-inputs`の後に`MON_WINDOWS_PARITY_ASSETS`も指定し、全モデルを確かめます |
| `windows_saved_speech_runs` | 保存した音声の文字起こしから、話者分離、議事録の作成までの流れ | `windows_real_models_download`を終えた`MON_WINDOWS_INTEGRATION_ROOT`。`MON_WINDOWS_QA_SAMPLE`に、合成した日本語音声のPCM16のWAV |

モデルの取得には数GiB以上のネットワークと空き容量が必要です（`tools/mon_windows_parity_assets.py`の上限は30 GiB）。検証用のフォルダーは`output/<作業名>/`の下に置き、終わったら消します。

## 所要時間の確認

通常スイートの目標は、依存キャッシュがある端末でコード変更後のビルドから完了まで約5分です。初回コンパイル、配布物の作成、CIの起動待ち、画面・セキュリティ検証を含む全体の5分保証ではありません。テストを分けてもコンパイル対象のソース自体は減らないため、無変更時だけ速い結果を変更後の結果と扱いません。

```sh
time make test-rust-quick
```

Windowsは`python tools/mon_ci_native_tests.py --suite quick --all-targets --timings-json "$env:TEMP/mon-rust-quick.json"`でワークスペース全体を計測します。端末のOS・CPU・メモリ・Rust版と、テスト件数、ビルド・実行・合計時間を併せて確認してください。他のビルドを重ねず、代表的な実装変更とテスト変更の後で連続3回300秒以内となった環境だけを達成済みとします。Macの計測をWindowsの達成結果へ転用しません。分類定義に過去の遅い実行の根拠があっても、最新ソースの5分達成を示すものではありません。

CIの計測JSONは既存の`buildSeconds`・`executionSeconds`・`totalSeconds`を維持し、`phaseSeconds`で通常テスト・追加ターゲット・Swift fixture・doc testなどを分けます。`executionSeconds`にはdoc test用Cargoのコンパイルも含むため、テスト本体だけの時間とは扱いません。Windowsは資材準備・QA・Storeの時間も別JSONに記録します。

個別ケースの診断には、cargo-nextestで同時実行を1件にして繰り返します。`--stress-count 3`は選んだテストを3回実行し、`--profile ci`はテストごとの時間をJUnit（`app/src-tauri/target/nextest/ci/junit.xml`）に残します。対象は`-E`のfiltersetで選び、複数の場合は`|`で並べます。一致するテストが0件なら失敗し、ignoredのテストは実行しません。これらの時間の合計を並列suiteの所要時間とは扱いません。

```sh
cargo nextest run --locked -p mon-storage --lib --profile ci --test-threads 1 --stress-count 3 --no-tests=fail \
  -E 'test(=storage::backup::operations::tests::restore_operation_preview_fully_reconstructs_read_only_reports_capacity_and_cleans_owned_copies_on_drop)'
```

Rustの`incremental=false`や`rlib`のみの生成は、既定設定へ自動適用しません。同じ入力・runner・依存キャッシュ条件でコンパイルと実行の合計を3回比較し、10%以上の短縮と両OSの配布物検証が揃った候補だけ採用します。比較では無変更のworkspace出力を再利用した結果を、新しいcheckoutの初期コンパイルと混同しません。

## ブラウザーとASR

`make check-browser`または`npm --prefix app run test:browser`は合成IPCを使う画面検査です。実機WebView、OS権限、実音声推論とは区別します。

画面検査はPlaywrightを直接実行します。テスト名が検査の名前なので、対象は`--grep`で絞ります。一覧は`test:browser:list`で確認できます。

検査を追加したら、[一覧](../../app/tests/browser-suites.mjs)にも載せます。載せ忘れた検査があると`npm test`が失敗します。製品の不具合が分かっていて、まだ直していないものを確かめる検査は、同じファイルの`knownFailures`に理由を書きます。失敗を期待した結果として扱い、不具合を直すと検査が失敗するので、そのときに記載を消します。検査を通すための置き場所にはしません。

```sh
npm --prefix app run test:browser -- --grep internal-logs-
npm --prefix app run test:browser:list -- --grep workspace
```

ブラウザーのエンジンは、macOSがWebKit、WindowsがChromiumです（アプリの画面もmacOSはWKWebView、WindowsはWebView2）。環境変数`MON_BROWSER_BROWSERS`（`webkit`・`chromium`をカンマ区切り）で手元だけ追加できますが、WebKitはmacOSでだけ実行します。PlaywrightのWindows版WebKitにはWeb Audio（`AudioContext`）がなく、再生・声サンプルなどの検査が失敗するためです。Windowsで`webkit`を指定すると警告を出して省き、`webkit`だけを指定した場合は理由を示して停止します。CIの構成（macOSはWebKit、WindowsはChromium）は変わりません。

CIのWindowsは、同じ画面検査をPlaywrightの`--shard`で2つのジョブ（`browser (windows-2022, shard 1/2)`・`2/2`）に分けて実行します。生成物の検査・Nodeのテスト・ビルドなど分割に依らない検査は、各OSの最初のジョブだけで実行します。診断の成果物は`browser-diagnostics-Windows-shard-<N>`のようにジョブごとに分かれます。手元では分けません。

`--grep`は正規表現で、いずれかの名前に一致すれば実行します。複数の名前を並べて一部を書き誤っても失敗しないため、一覧で件数を確かめてください。CIが変更に応じて選ぶ名前は[CIの判定の単体テスト](../../tests/test_mon_devsecops.py)で確かめます。

失敗したテストは、全テストの後に1件ずつ、トレース付きで1回だけ再実行します。再実行で成功しても実行全体は失敗です。結果は`output/playwright/`に保存し、HTMLレポートは`report/`、トレースは`results/`の下の名前が`-retry1`で終わるフォルダーにあります。別のポートで実行する場合は環境変数`MON_BROWSER_PORT`を指定します。結果は`output/playwright/port-<番号>/`に分かれます。

CIでは実行全体を30分で打ち切ります。打ち切った時点で再実行を終えていないテストは、失敗の詳細の注釈が出ないため、実行の要約の注釈とレポートで確認します。

ASR変更時は `cargo nextest run --locked -p mon-desktop --lib --no-tests=fail asr model_ transcription analysis_flow ipc_acl` で Desktop の接続を、`cargo test --locked -p mon-processing --lib` で解析入力やワーカー実行を確認します。実モデル資材と許可された合成音声がある場合のみ、`MON_ASR_ASSETS=/absolute/assets cargo test --locked -p mon-processing --lib native_asr_models -- --ignored` で追加確認します。必要な資材と条件は[テストの定義](../../crates/mon-processing/src/transcription/asr.rs)を確認してください。

## 任意の品質と性能評価

音声と正解データに同意・匿名化・内容ハッシュを付け、OS・端末・電源・モデル・実行ファイル・実行時間・最大RSSと人手確認を記録します。手順とCLIは[評価キット](../../evaluation/README.md)を参照してください。準備確認は次のとおりです。

```sh
python3 tools/mon_eval.py doctor
python3 tools/mon_eval.py validate
python3 tools/mon_eval.py list-scenarios
```

既存キットは16GB端末・10話者・会議アプリ／機器の評価条件を保持しています。32GBの開発機や短い合成入力の結果を保証値へ転用しません。議事録の構造化項目・根拠IDの採点は旧評価器の入力契約であり、現行Markdown UIの必須機能ではありません。機械採点に必要な形式と、人間による内容確認を区別してください。

文字起こしモデルの候補は、公開データ（FLEURS・AMI）と本物の常駐ワーカーで比べられます。手順は[文字起こしモデルの比較手順](../../.agents/skills/local-ai-integration/references/asr-model-comparison.md)、道具は`tools/mon_asr_eval.py`です。データと結果は`output/`などの`.gitignore`対象に置きます。

今後の評価結果を記録する場合は、対象版・試行ID・入力／モデル／実行ファイルのSHA、端末条件、実測値、内容レビュー、未測定事項、採否の理由を残します。採用方針が変わる場合だけADRへ反映し、工程ごとの検証日誌を増やしません。評価実施を今回の完成扱いの前提へ戻しません。
