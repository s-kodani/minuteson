# macOSでのビルドとRustのテスト

## macOSでのQAビルド

Mac で QA 版を作るとき、同じ出力先のアプリが起動中なら上書きせず、`CARGO_TARGET_DIR` で別の出力先に作る。起動中のアプリは終了させない。

## macOS で Rust の heavy・full を動かす

`make test-rust-heavy` や `--suite full` は、先に `app/build-macos.sh` で配布資材（画面・通知文・推論ワーカー・録音ヘルパー・診断ヘルパー）を作る。資材がないと、`mon-desktop` の build.rs が `tauri.macos.conf.json` のリソース（`probes/diarization-helper/.build/mon-diarization-helper` など）を見つけられず、ビルドで失敗する。`make test-rust-quick` は配布用リソースの準備を無効にするので、先の準備は要らない。手順は[テストの手引き](../../../../docs/guides/testing.md#手元のrustテスト)にある。Rust のテストを動かす道具は `tools/mon_ci_native_tests.py` である。
