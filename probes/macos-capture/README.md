# macOS 二系統録音プローブ

MinutesOnの録音ヘルパーとして、マイクを入力専用のAUHAL、PCの再生音をScreenCaptureKitまたはCore Audio Tapsで取得する。時間を指定したプローブは入力別のCAF（非圧縮PCM）へ保存し、通常の会議録音と5秒テストは[録音仕様](../../docs/spec/recording.md)に従ってWAVへ保存する。ScreenCaptureKitは全体・単一アプリ、Core Audio Tapsは指定した複数のAudio Processを対象にする。会議サービス固有APIには依存しない。両方式を同じ条件で比べ、権限・同期・欠損と対象外音声の混入を確認する。

マイク用AUHALは入力のbus 1を有効、出力のbus 0を無効にしてから選択したデバイスへ接続する。録音用に出力ストリームを開始せず、OSの既定出力や出力形式を設定しない。Bluetooth機器側の通話プロファイル変更自体を防ぐものではないため、同じBluetooth機器をマイク・スピーカーに使う構成と、出力先を切り替える構成を実機で確認する。

入力の変更通知だけでは切断と判断せず、制御処理で選択中の実デバイス・UID・入力形式とPCMの到着を確認する。これらが維持されている場合は取得を続け、確認できない場合はその入力だけを停止・再取得する。古い接続のコールバックを新しい接続の証拠にせず、OSでの停止を確認できない取得を正常終了扱いにしない。初期化・停止待ちでも他方の録音と入力状態の更新を続ける。詳細な再試行間隔と保存失敗の扱いは録音仕様を参照する。

AUHALの設定・起動・停止は専用の直列処理が所有する。音声コールバックは既存のPCM上限内で事前確保した容量を確認して入力を取得し、OSのサンプル時刻・ホスト時刻を引き継ぐ。コールバック内でUIDや形式を問い合わせず、制御側で確認済みの接続世代を使う。変更通知後は同じ接続を再確認するまでPCMを採用しない。

## ビルド

```sh
cd probes/macos-capture
swift build
./build-bundle.sh
```

Core Audio Tapsの権限説明には`NSAudioCaptureUsageDescription`が必要なため、実録音は`build-bundle.sh`が作る`.build/MONCaptureProbe.app/Contents/MacOS/mon-macos-capture`を使う。スクリプトは生成したアプリにアドホック署名を付ける。再ビルドで権限の再確認が必要になる場合がある。

## 実行

録音は周囲の音声とPCで再生中の音声をファイルへ保存する。評価参加者の同意を得て、機密情報や通知音が入らないことを確認してから実行する。
以下は30秒の動作確認例です。評価用の時間・シナリオは[評価キット](../../evaluation/README.md)の設定に合わせて指定します。

```sh
.build/MONCaptureProbe.app/Contents/MacOS/mon-macos-capture \
  --output /absolute/path/to/run-directory \
  --duration 30 \
  --mode system \
  --scenario macos-meet-chrome-system-headset
```

選択可能なアプリとPIDを表示し、アプリ録音を実行する:

```sh
.build/MONCaptureProbe.app/Contents/MacOS/mon-macos-capture --list-apps
.build/MONCaptureProbe.app/Contents/MacOS/mon-macos-capture \
  --output /absolute/path/to/another-empty-run-directory \
  --duration 30 --mode application --pid 1234 \
  --scenario macos-meet-chrome-application-headset
```

出力先は新規または空のディレクトリを指定する。既存の録音を上書きしない。アプリ選択はScreenCaptureKitの`SCRunningApplication`に一致する単一アプリであり、ブラウザの特定タブや子プロセスを漏れなく含む保証はない。Chrome・Edge・Zoom・Teamsの各構成で、意図した音が取得できるかを実測する。

Core Audio Taps方式では、現在音声を扱っているプロセスのPIDを列挙して必要なものを複数指定する。子プロセスが後から開始された場合は今回のタップに自動追加されない。ブラウザの実行構成ごとに対象PIDを確認する。

時間を指定した検証で明示停止も受け付ける場合は`--stop-on-file`を付ける。このモードでは`--duration`（省略時30秒）を上限として録音し、出力ディレクトリ内に`stop.request`が作成されると、通常の監視間隔約200msで停止・CAF確定を開始する。停止完了までの時間を保証する値ではない。ファイルを置くだけで録音成功にはならず、プロセス終了と`manifest.json`の`state`、両CAFの検証を待つ。既定動作は従来どおり指定時間で停止する。

Tauriからの会議録音は`--until-stopped --stop-on-file --parent-pid <親PID> --input-level-owner <録音のUUID> --capture-format wav-v1 --backend coreaudio`で起動する。4時間の期限では止めず、停止ファイルまたは親プロセスの消失で停止・確定を開始する。`--until-stopped`には両方の停止手段と`--input-level-owner`・`--capture-format wav-v1`が必須で、`--duration`との併用は拒否する。時間上限を要求していないため、このモードのmanifestでは`requestedDurationSeconds`を省略する。正式評価の時間指定プローブを置き換えるものではない。異常終了後のファイルはアプリの回復処理で確認するまで保存済み扱いにしない。

既存の署名済みヘルパーを使う開発環境では、アプリとヘルパーを同じソースへ再ビルドする。古いヘルパーは新しい引数を拒否するため、以前のバイナリで制限撤廃を検証したことにはならない。

会議録音の時刻・欠損・保存確定と入力再取得の動作は[録音仕様](../../docs/spec/recording.md)を参照してください。manifestの形式と製品側の受入れを揃え、合成プローブの成功と実機の同期精度は分けて確認します。

```sh
.build/MONCaptureProbe.app/Contents/MacOS/mon-macos-capture --list-audio-processes
.build/MONCaptureProbe.app/Contents/MacOS/mon-macos-capture \
  --output /absolute/path/to/coreaudio-run-directory \
  --duration 30 --mode application --backend coreaudio \
  --pid 1234 --pid 5678 \
  --scenario macos-meet-chrome-application-headset
```

初回はmacOSの「画面とシステムオーディオ録音」とマイク権限が必要になる。拒否した場合は録音済みと扱わず、`manifest.json`の状態と標準エラーを確認する。
ScreenCaptureKitの停止でエラーが出た場合も、受信済みCAFの確定を試みた後に`state: failed`とする。ファイルが残っていても合格扱いせず、形式・長さと末尾欠損を実機で確認する。

出力:

- `microphone.caf`: マイク側
- `system.caf`: PC音声側
- `manifest.json`: OS、形式、開始・終了、フレーム数、ドロップ、エラー

4時間の録音ではWAVのサイズ上限を超える場合があるため、macOSプローブはCAFを使う。

Core Audio Tapsのソースとビルドだけでは、音声を正しく取得した証明にならない。両方式で録音結果・音質・アプリ外音声の混入を実測し、別々に記録する。
