# Windowsでのビルド

CMake／MSBuildを含むQA・NSIS・MSIXのビルドや、Windowsの資材準備を行うときに読む。

**Codexの場合だけ**：このリポジトリをWindowsサンドボックスで構築すると、MSBuildの子ノードが繰り返し起動したままコンパイラが進まず、制限外での再実行では進む事象を確認している。CMake／MSBuildを含むQA・NSIS・MSIXビルドやWindows資材準備は、最初の実行から`exec_command`に`sandbox_permissions: "require_escalated"`を指定する。停止を再現してから実行環境を切り替える手順にしない。実行権限の審査は通常どおり受ける。

- npmのキャッシュは書き込み可能な`<workspace>/output/npm-cache`を`npm_config_cache`へ指定し、ビルドの子プロセスにも引き継ぐ。
- （Codexの場合だけ）誤ってサンドボックス内で開始したビルドが停止した場合は、その実行を中断し、所有する子プロセスの終了を確認してから同じソースで再実行する。
- 同時に二つのビルドを動かさない。
- 中断した実行のソース証跡と`.cache/windows-runtime/package-update-*`等の一時領域は、今回作成した対象を特定して整理する。既存の共有キャッシュや別作業の成果物は保持する。
- CMakeが「source ... does not match the source ... used to generate cache」でビルドキャッシュを拒否した場合は、エラーに出たビルドディレクトリだけを作り直す。展開先が変わる前の古いキャッシュが原因であり、`.cache`全体や別のビルドディレクトリは消さない。ワーカーのビルド先は準備スクリプトが自動で作り直す。
- 日本語のWindows（既定のコードページ932）では、`/utf-8`のないMSVCターゲットが日本語のコメントを読み誤り、C4819の警告のあとに無関係な行でコンパイルエラーになる。GitHub ActionsのWindowsは英語環境のため検出できない。C4819が出たら、ソースを直す前にコンパイルオプションを確認する。
