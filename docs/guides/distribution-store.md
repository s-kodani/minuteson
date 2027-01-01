---
type: "Guide"
title: "Microsoft StoreのMSIX配布"
description: "Store原本の生成・照合、同一内容のローカル検証と提出時の確認。"
tags: ["windows", "store", "msix"]
status: "stable"
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/app/build-windows-store.ps1"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/app/windows-store.json"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/tools/prepare-windows-store-test.ps1"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/docs/windows-store-test.md"
  - resource: "https://github.com/s-kodani/minuteson/blob/2d4d96801cdb1b6f849f20d370aa295905409cec/docs/verification/windows-store-dpi-process-audit-2026-11-01.md"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/tools/mon_store_submission.py"
  - resource: "https://github.com/s-kodani/minuteson/blob/bddf5c66505d0d2c097eb55ae05806b9389f306b/tools/mon_store_provenance.py"
---

# Microsoft StoreのMSIX配布

公開の開始とバージョンタグ管理は[GitHubでの開発とリリース](development-workflow.md)に従います。以下はOS固有の処理・手元での確認方法です。CIの認証と再実行は[DevSecOps運用](devsecops.md)を参照してください。

## パッケージ生成

[Windowsビルド環境](build-windows.md)に、Windows SDKのx64 MakeAppxとMakePRIを追加します。リポジトリルートで実行します。

```powershell
powershell -NoProfile -File app/build-windows-store.ps1 -ValidateOnly
npm.cmd --prefix app run tauri:windows:store:build
```

Partner CenterのName・Publisher・PublisherDisplayNameは[Store設定](../../app/windows-store.json)に完全一致で指定します。アプリの版は共通Tauri設定を使い、MSIXは末尾0を付けます。Store用の末尾は0で予約し、更新では先頭3要素を増やします。

生成はソース記録、本体・ランタイム構築、CTest、ステージ作成、MakePRI索引、MakeAppx検証、全ペイロードのSHA照合、配布用コピー更新の順です。Store原本は未署名で作り、自前の公開署名を要求しません。CIでは、同じjobで成功したCTestを[繰り返さず](build-windows.md#ciでの準備済み資材の再利用)、リリース候補は未署名インストーラーと同じ`app/src-tauri/target-unsigned`で構築します。

- 原本：`output/windows-store/MinutesOn_<version>.0_x64.msix`
- ソース・構築記録とステージ：`output/windows-store-work/<build-id>/`
- 検証：同ディレクトリの`source.json`と`build.json`

```powershell
python tools/mon_windows_msix.py verify --manifest 'output/windows-store-work/<build-id>/build.json' --package 'output/windows-store/MinutesOn_<version>.0_x64.msix' --require-current-source
```

`installedVerification`と`certification`は`pending`、`distributionReady`は`false`として生成します。実際の検証・認定は別に記録します。

### 起動中の更新延期

生成する`AppxManifest.xml`は、`Properties`配下に`uap17:UpdateWhileInUse`の値`defer`を宣言します。最低OSのWindows 11 24H2（build 26100）はこの設定に対応しています。録音・解析中とトレイ常駐中を含め、起動中の更新適用を延期し、正常終了後の適用を待つ方針です。OS更新やシステム再起動による終了は対象外です。[Microsoftの仕様](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap17-updatewhileinuse)を参照してください。

パッケージ照合はこの宣言を含むマニフェスト全体を比較します。設定を削除・書換えしたパッケージは、ハッシュ記録だけを作り直しても拒否します。初導入の旧版からの更新と、設定を含む版同士の更新は分けて検証します。実機手順は[MSIXのローカル実機検証](testing-windows-msix.md#起動中の更新延期を確認する)に記載します。

## 原本と同じ内容のローカル検証

署名済みコピーを用意した後の証明書登録・導入コマンドと機能チェックリストは[MSIXのローカル実機検証](testing-windows-msix.md)を参照してください。同じ版数で検証する場合も、インストール済みの本体ハッシュを照合して今回のビルドを識別します。

Windows 11 24H2以降の隔離検証環境を使います。Windows Serverの構築成功は対象クライアントOSへのインストール確認の代わりにはなりません。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/prepare-windows-store-test.ps1 -BuildWorkspace '<変更のないビルドworktree>' -BuildManifest '<完了したbuild.jsonの絶対パス>' -ExpectedCommit '<完全なコミットSHA>' -StorePackage '<未署名原本MSIXの絶対パス>' -CreateCertificate
```

初回だけ`-CreateCertificate`を付けます。検証用証明書は有効期間90日、CurrentUser\Myの非エクスポート可能な鍵として保持し、次回は同じ鍵を再利用します。複数候補がある場合は`-CertificateThumbprint`で指定します。

準備ツールは原本をコピーして署名し、元の版数・マニフェスト・全ペイロードが一致することを検査します。出力は`output/windows-store-test/<準備ID>/`で、`test-manifest.json`の`payloadChanges`が空、`originalVersion`と`testVersion`が一致することを確認します。秘密鍵は出力しません。

署名準備が成功すると、今回の成果物情報と導入・検証・後片付けをまとめた`検証手順.md`を同じフォルダーへ必ず自動生成します。検証手順はMarkdown（`.md`）で渡し、検証一式のZIPにも含めます。

準備だけでは信頼登録・インストール・アプリ停止・データ変更は行いません。初回の公開証明書の拇印を確認して検証端末のLocalMachine\TrustedPeopleへ登録します。アプリを正常終了してから署名済みコピーを`Add-AppxPackage -Path '<署名済みMSIX>' -ErrorAction Stop`で導入し、スタートメニューから確認します。

同じ版数で内容が違うパッケージを通常更新として使わず、データを保つ更新では同一Identityのまま版数を上げます。ローカル署名とStore再署名の同一版への切替が拒否される場合は、バックアップと別環境、または後続の高いStore版による切替を計画します。アンインストールやリセットで回避しません。

## データとアイコン

Store版の識別子は`jp.mon.desktop.store`です。EXE版・QA版と保存先・起動を分離し、移行にはアプリのバックアップと追加復元を使います。モデル本体は設定から取得し、録音ヘルパー・推論ランタイムは同梱します。WebView2 Evergreenが削除されている場合は修復が必要です。

背景なしタスクバーアイコンは既存SVGから`node app/scripts/generate-windows-unplated-icons.mjs`で再生成できます。生成済みPNGと各サイズ・テーマのMakePRI索引を同梱し、通常のMSIXビルド中に画像を再描画しません。

## 提出と実機確認

起動と権限、実マイク・PC音声、取り込み、モデル導入・CPU／Vulkan推論、常駐と全プロセス終了、EXE／QAとのデータ分離、更新と保持を確認します。Partner Centerへは検証用署名コピーではなく未署名原本を提出します。

名称・説明・スクリーンショット、録音と声の特徴量・ログの保存／削除、モデル取得の通信を説明するプライバシーポリシー、第三者条件を準備します。存在を確認していない公開URLを記載しません。

WACK実行記録にはDPIのInfrastructureエラーと任意のプロセス検出指摘が残っています。静的な名前一致だけで実際のシェル起動や誤検知を断定せず、同梱プログラムの呼出し元と実動作を確認します。検査を通すためにバイナリ文字列やWindowsAppsのACLを変更しません。過去の詳細はフロントマターの出典を参照してください。

## Storeの説明文・機能一覧・スクリーンショット

Storeの製品ページに出る説明文・機能一覧・スクリーンショットは、`store/listings/<言語>/`に置いたものを、Releaseの公開後の送信で反映します。Partner Centerでこの3つを直しても、次の送信でリポジトリの内容に戻ります。「このバージョンの新機能」は、これまでどおりRelease本文のStore向け文面を使います。

| ファイル | 内容 | 条件 |
| --- | --- | --- |
| `description.txt` | 説明文 | 1〜10,000文字 |
| `features.txt` | 機能一覧。1行に1件 | 1〜20件、1件200文字以内、空行なし |
| `screenshots.json` | 画像のファイル名と説明。書いた順に登録 | 1〜10枚、説明は1行で200文字以内 |
| `screenshots/*.png` | 画像 | 1366×768〜3840×2160、50MB以下、名前は英小文字・数字・ハイフン |

- 変えるときはファイルを直してPRを出します。条件は`tests/test_mon_store_listing.py`がCIで確かめます。
- 送信に使うのは、公開したタグの時点の内容です。タグより後にmainで直した内容は、次のリリースから反映されます。掲載内容だけを、リリースなしで送る機能はありません。
- 置いていない項目は、Storeの今の内容を変えません。名称・短い説明・検索語・ロゴ・価格・年齢区分・プライバシー情報は対象外で、Partner Centerで変えます。
- フォルダーの言語は、Partner Centerに登録済みの掲載言語に合わせます。未登録の言語があると、提出を作る前に停止します。
- スクリーンショットは、実在の会議や個人の情報を含まない架空のデータで撮ります。画面を変えたリリースでは、候補を作る前に、説明文・機能一覧・スクリーンショットが今の画面と合うかを確かめます。

## Actionsでの送信承認と状況照会

mainの全件検証で作成した`release-store`のMSIX原本を、最終ローカル検証・Release公開後も使います。公開時に再ビルドしません。GitHub ReleaseのPublish後、Actionsの**Review deployments → release-store → Approve and deploy**で承認してから送信します。初回公開・資格情報・Environmentの設定は[DevSecOps運用](devsecops.md#store更新の有効化と再開)に従います。

定期処理は既存提出IDのGET statusだけです。`PendingCommit`でもPUT・upload・commitへ進みません。中断した送信の再開は`operation=submit`と公開済み`release_id`を指定し、承認後に同じID・原本で実行します。
