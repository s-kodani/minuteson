# Windows 二系統録音プローブ

WASAPI録音ヘルパーの時間指定による検証用CLI。マイクは録音エンドポイント、PC音声は出力エンドポイントのループバックで取得する。録音中は別々のWAVを512MiB以下のセグメントへ分割し、パケット数、無音フレーム数、時刻異常、データ不連続を`manifest.json`へ記録する。

Windows 11 24H2以降・x64を対象とし、デスクトップの録音ヘルパーとして構築・同梱します。製品側の録音・5秒テスト・入力列挙・取り込み・保存との接続は[録音仕様](../../docs/spec/recording.md)、アプリ全体の準備は[Windowsビルド](../../docs/guides/build-windows.md)を参照してください。

製品から起動する経路は`--capture-format wav-v1`で保存契約を指定します。通常録音は共通Rustコアで取得時刻を揃えて合成し、16 kHz・モノラル・PCM16の`recording.wav`へ追記します。音声本体を複製せず、`single-wav-owner.json`、`single-wav.json`、`wav-00000001.json`等で所有と確定範囲を記録します。5秒テストは個別確認用の`microphone.wav`と`system.wav`、取り込みは直接WAVを作成します。以下の時間指定の計測CLIは、製品の単一WAV保存とは別の診断経路です。

製品の「PC全体」は全ての有効な出力エンドポイントを直接取得し、QPC時刻に合わせて合成します。以下の時間指定CLIは、指定または既定の出力エンドポイント1件を検証する用途です。

## ビルド

Visual Studio 2022、Desktop development with C++、Windows 11 SDKを入れたx64 Native Tools Command Promptで実行する。

```bat
cmake -S probes\windows-capture -B probes\windows-capture\build -A x64
cmake --build probes\windows-capture\build --config Release
```

## 実行

以下は30秒の動作確認例です。評価時間・会議アプリ・出力機器・シナリオIDは[評価キット](../../evaluation/README.md)の実際の条件に合わせます。

```bat
probes\windows-capture\build\Release\mon-windows-capture.exe --output C:\mon-eval\run1 --duration 30 --scenario windows-meet-chrome-system-headset
```

既定の入出力先と会議アプリの利用先が異なる場合は`--render-device-id`、`--microphone-device-id`でWindowsのエンドポイントIDを指定する。出力先を確認せずに「PC全体を取得した」と判定しない。

録音スレッドの失敗は指定時間を待たず検出し、停止時は両トラックの終了処理を試みる。受信フレームがゼロなら`state: failed`を記録する。失敗マニフェストにもシナリオ・要求時間・エラーを残すので、音声が保存できなかった試行も失敗の証拠として評価の記録に残せる。無音フレームを受信しただけでは、会議音声を取得できたとは判定しない。

参考: [WASAPI loopback recording](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording)、[IAudioCaptureClient::GetBuffer](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer)。
