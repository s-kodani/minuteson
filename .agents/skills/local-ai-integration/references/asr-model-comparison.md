# 文字起こしモデルの比較手順

文字起こしモデルを新しく採用する・置き換えるときに、候補を同じ条件で比べる手順。
評価全般の観点は[ローカルAI評価の観点](evaluation-plan.md)にあり、ここには重複させない。
道具は `tools/mon_asr_eval.py`（標準ライブラリだけ。採点・計測の部品は `tools/mon_eval.py` と共有）。
文字起こし以外のモデルも、手順の骨格（利用条件 → 公開データ → 本物の実行経路 → 指標 → 記録 → 基準 → 後片付け）は同じにする。

## 1. 利用条件を先に確かめる

実装や計測の前に、重みの利用条件を本文で読む。モデルカードの `license` の一語や、変換版の配布ページだけで判断しない。

- 重み本体（元の公開者）と変換版（sherpa-onnx など）の両方について、LICENSE 本文を固定したコミットで取得し、SHA-256 を控える。
- 次を読み取り、`app/model-catalog/model-license-policy.json` の既存の項目（`licenseNames`・`summary`・`restrictions`・`requiredNotices`）で表せるかを確かめる。
  - アプリと別に取得させる形での配布・再配布の可否
  - 商用利用の可否
  - 表示義務（出典・作者・モデル名の保持など）
  - 条項が将来の改定で自動的に変わるか、許諾が自動的に失われる条件があるか
- 本文は `third-party/model-licenses/` に同梱し、クレジットでも表示する（既存の方式）。
- 既存の方針で表せない条件が見つかったら、実装に進まず利用者に判断を求める。

## 2. 公開データを選ぶ

利用者の会議を評価に使わない。公開データで精度の傾向を見て、日本語の会議は許可を得た実会議で補う。

| データ | 用途 | 注意 |
| --- | --- | --- |
| FLEURS（ja_jp・en_us の test、CC-BY-4.0） | 日本語・英語の読み上げ。モデル同士の精度差の確認 | 会議と条件が違う（読み上げ・近接マイク）。同じ文を複数の話者が読むので、文で重複を除く。ほぼ無音の録音（RMS が −40 dBFS 未満）が混じるので除く |
| AMI Meeting Corpus（test の会議、CC-BY-4.0） | 英語の実会議。遠くのマイク1本（SDM。会議室に近い）と、ヘッドセットの混合（IHM）の2条件 | 重なる発話・フィラーが多い。語の表記（`UM`・`UH`）が揺れるので、正規化を固定する |
| 合成の長尺（FLEURS をつないだ1時間） | 処理時間と最大メモリ | 精度の根拠にしない |

日本語の会議の公開データは乏しい。FLEURS の ja は読み上げで、会議の聞き取りにくさ（重なり・言い淀み・遠いマイク）を含まない。
補うには、同意を得た実会議を使い、既存の評価キット（[評価キット](../../../../evaluation/README.md)）の手順に従う。
音声と文字起こしを Git・チャット・外部サービスへ出さず、評価した人が候補の出力を聞き比べて、欠落・誤認識・読みやすさを記録する。
この比較は参考であり、数値の保証値にしない。

取得するデータは `output/<作業名>/` または `evaluation/data/` の下に置く（`.gitignore` 対象）。リポジトリに入れない。

## 3. 実行の経路

推論は、製品が実際に起動する常駐ワーカー（`mon-transducer-worker`）の連続 VAD の経路で行う。
試作のワーカーを使うときは、製品と同じ `probes/inference-worker/` のソースに候補の分岐だけを足し、VAD・復号上限・スレッド数は製品の値のままにする。

製品の既定値（変えない）:

- スレッド 4（解析ジョブの既定）
- Silero VAD：しきい値 0.5、最短発話 0.25 秒、最短無音 0.5 秒、最長 30 秒、前後の余白 0.2 秒
- 連続 VAD の復号上限：ReazonSpeech は `--decode-seconds 15`、SenseVoice Small と Haas-ja-v1.5 は 30（1.3.12 までは全モデル 15 秒）、先読み 0
- 区間ごとに1つの発言として認識する

`tools/mon_asr_eval.py run` はこの引数でワーカーを起動し、`staged.jsonl` の発言を採点する。
モデルの引数は `--` の後に書く。

## 4. 実行のコマンド

準備（一時の仮想環境。リポジトリに入れない）:

```sh
python -m venv output/<作業名>/venv
output/<作業名>/venv/bin/python -m pip install whisper-normalizer   # 英語の正規化（任意）
```

データの取得とテストセットの作成:

```sh
python tools/mon_asr_eval.py fetch fleurs-ja --data-dir output/<作業名>/data
python tools/mon_asr_eval.py fetch fleurs-en --data-dir output/<作業名>/data
python tools/mon_asr_eval.py fetch ami-sdm --data-dir output/<作業名>/data
python tools/mon_asr_eval.py fetch ami-ihm --data-dir output/<作業名>/data

# 100発話を無音でつないだもの（発話ごとの採点）
python tools/mon_asr_eval.py build-utterances fleurs-ja --data-dir output/<作業名>/data --out output/<作業名>/sets/fleurs-ja --count 100
python tools/mon_asr_eval.py build-utterances ami-sdm   --data-dir output/<作業名>/data --out output/<作業名>/sets/ami-sdm-utt --count 100
# 1会議の連続した区間（区間の境目の欠落・重複を見る）
python tools/mon_asr_eval.py build-meeting ami-sdm --data-dir output/<作業名>/data --meeting ES2004a --minutes 20 --out output/<作業名>/sets/ami-sdm-meet
# 1時間以上（処理時間と最大メモリだけを見る）
python tools/mon_asr_eval.py build-utterances fleurs-ja --data-dir output/<作業名>/data --out output/<作業名>/sets/long-ja --seconds 3600
```

候補の実行（時間・最大メモリ・採点を `result.json` に残す）:

```sh
python tools/mon_asr_eval.py run --worker <mon-transducer-worker> --library <sherpa-onnx-c-api> --vad <silero_vad.onnx> \
  --audio output/<作業名>/sets/ami-sdm-meet.wav --reference output/<作業名>/sets/ami-sdm-meet.json \
  --lang en --english-normalizer whisper --out output/<作業名>/runs/ami-sdm-meet.<候補> \
  -- --model <model.onnx> --tokens <tokens.txt> <候補ごとの引数>
```

比較対象が別のエンジン（例：whisper.cpp。製品はサポートを終了したが、比較の基準として使える）のときは、その CLI を `measure` で測り、出力を `score` で同じ基準に通す。

```sh
python tools/mon_asr_eval.py measure -- <whisper-cli> --model <ggml.bin> --file <set>.wav --language en --output-json --output-file <out>
python tools/mon_asr_eval.py score --reference <set>.json --hypothesis <out>.json --format whisper-json --lang en --english-normalizer whisper
```

## 5. 指標と正規化

- 日本語は CER、英語は WER。誤り数は置換・欠落・挿入に分けて記録する。
- 発話単位のセットは、認識された発言を、最も重なる参照区間へ割り当てる。どの区間にも重ならない発言は挿入に数える。
- 発話単位のセットは、区間への割り当てに加えて、参照の全文と認識の全文を時刻順につないで比べた値（`whole_text`）も出す。モデルによって発言の区切り方が違う（Whisper は複数の参照区間にまたがる発言を作りやすい）と、割り当ての値は、区切りの違いだけで挿入と欠落が増える。モデル間の精度の比較には `whole_text` を使い、区間ごとの値は区切りの違いを見るときに使う。
- 1会議の連続区間は、区間全体の語列を比べる。区間の境目（前後3語以内）の挿入・欠落と、境目で語が繰り返された回数も出す。
- 日本語の正規化：NFKC、大文字小文字の統一、句読点・記号・空白・制御文字の除去。数字の書き方（漢数字と算用数字）が違うモデルを比べるときは、漢数字を算用数字へ統一した値（`numerals_unified`）も出す。
- 英語の正規化：Whisper の `EnglishTextNormalizer`（`--english-normalizer whisper`。数字・綴り・省略形を統一する）に加え、フィラー（`um`・`uh`・`mm`・`hmm`・`mhm` など）を両側から除く。入れていない環境では `basic`（小文字化・句読点除去・ハイフンで分割・フィラー除去）になるので、結果にどちらを使ったかを残す。
- 句読点や ITN（数字化）の有無は、正規化で消えるため精度差には出ない。読みやすさと下流（議事録）への影響は、出力を読んで別に判断する。

## 6. 記録する条件

結果と一緒に、再現できる条件を残す。

- モデル・ワーカー・音声・参照の SHA-256（`result.json` に `worker_sha256` と `audio_sha256`。取得したデータは `sources.json` に URL とハッシュ）
- スレッド数、言語指定（自動判定か固定か）、ITN の有無、量子化（int8／fp32）、使った正規化
- OS・CPU・メモリ、電源（`python tools/mon_eval.py doctor`）
- 処理時間（音声の長さに対する比）と最大メモリ。最大メモリは対象のワーカー1プロセスのピーク（Windows は PeakWorkingSetSize、macOS は RSS）
- 試作のワーカーを使った場合はその旨と、製品との差

## 7. 判断の基準

数値だけで決めない。次を同じ表にそろえて判断する。

- 精度：読み上げ（FLEURS）と会議（AMI）の両方で、置き換え前の候補と同等以上か。片方だけ良い場合は理由を調べる。極端に悪い版（実際に、変換の版によって CER が数倍になった例がある）は、版を替えて確かめる。
- 区間の境目：欠落・重複が、置き換え前の候補より増えていないか。
- 速さと最大メモリ：想定する最小の端末で、解析が現実的な時間に終わるか。
- 容量：取得量と必要な空きが許容範囲か。
- 利用条件：1 の確認が済み、表示義務を画面とクレジットで満たせるか。
- 未測定の条件（日本語の会議・話者の多い会議・雑音）は、測っていないと書く。公開データの結果を、会議での品質保証として報告しない。

## 8. 後片付け

- 取得したデータ・テストセット・ログ・試作のワーカー・仮想環境は `output/<作業名>/` に置き、終わったら削除する。
- 残すのは、記録として必要な数値の表と、PR 本文の下書きだけ。
- 使用中のプロセスを終了してから削除する。インストール済みのアプリとその保存領域には触れない。

## 9. 記録：SenseVoice Small の版と sherpa-onnx の版（#398）

7 の「極端に悪い版は、版を替えて確かめる」の結果を残す。

- SenseVoice Small の 2025-09-09 版（sherpa-onnx の配布物）は使わない。FLEURS の日本語で CER 約79%、英語で WER 約25%、AMI の会議でも 2024-07-17 版の約2倍の WER になる（2024-07-17 版は日本語 CER 9.7%・英語 WER 10.1%）。
- 原因は sherpa-onnx の版ではなくモデル。2025-09-09 版は `ASLP-lab/WSYue-ASR` の `sensevoice_small_yue`（広東語向け）から変換したもので、`iic/SenseVoiceSmall`（2024-07-17 版）とは重みが別（入出力と語彙数は同じ）。sherpa-onnx の [#3064](https://github.com/k2-fsa/sherpa-onnx/issues/3064) も、同じモデルではないとしている。
- sherpa-onnx を 1.13.8・v2.0.0・v2.0.4 で比べても、SenseVoice（2024-07-17・2025-09-09）と ReazonSpeech-k2-v2 の認識結果（本文・時刻）、Silero VAD の区間、声の特徴量（全ビット）は同一で、言語を固定しても直らない。つまり、版を上げて直す方向では解決しない。
- 版を上げたときに変わるのは話者分離だけ。v2.0.0 は 1.13.8 と同一で、v2.0.3 以降（v2.0.4 で確認）は出力が変わる（話者数は実際の人数に近づく向き）。将来更新するときは、AMI など正解のある会議で話者分離を比べる。配布物のライブラリが大きくなり（v2.0.4 で Windows +2.0 MB、macOS +3.3 MB）、ワーカーの C の型（`SpeechSegment.start` が64ビットになる）、固定したハッシュ、macOS の確認も更新が要る。
- 新しい SenseVoice の版を評価するときは、モデルの出どころ（README・メタデータの `model_author` と `comment`）を先に確かめ、`iic/SenseVoiceSmall` の系統かどうかを見る。

## 10. 記録：Haas-ja-v1.5 の変換と量子化

公式モデルを `tools/mon_haas_onnx.py` で変換し、連続 VAD の経路で比べた結果を残す。

- 条件：FLEURS の日本語 240 発話（約58分）、4 スレッド、Ryzen AI Max+ 388（Windows）。値は CER（%、低いほど正確）。雑音・残響・小音量は、同じ音声を加工したもの。

| 条件 | Haas 8ビット（採用） | Haas 4ビット | ReazonSpeech 軽量版 | SenseVoice Small |
| --- | --- | --- | --- | --- |
| そのまま | 4.37 | 4.27 | 9.18 | 9.68 |
| 雑音（SN比 10 dB） | 5.06 | 4.97 | 8.77 | 10.14 |
| 残響 | 8.11 | 7.92 | 13.02 | 15.94 |
| 小音量（−50 dBFS） | 6.57 | 6.73 | 12.45 | 11.79 |
| 処理時間（音声の長さに対する割合、30分の音声） | 1.3% | 2.1% | 1.2% | 1.2% |
| 最大メモリ（MiB） | 約1,160 | 約1,120 | 約552 | 363 |

- 量子化しない版は CER 4.34%、最大メモリ約2.8 GB。8ビットにしても精度はほとんど変わらない。
- 4ビットはファイルが約230 MB小さいが、処理時間が約1.6倍になるため採用しなかった。
- エンコーダーの点ごとの畳み込み（カーネル幅1の Conv）をそのまま量子化すると、x64 では約3倍遅い。同じ計算の MatMul に書き換えてから量子化する。
- 前後に無音を足さないほうが正確（ReazonSpeech とは逆）。
- 1秒前後の短い区間では、結果が空になることがある（小音量で312区間のうち42区間）。多くは ReazonSpeech が「あっ」「はい」などを誤って出す区間だったが、1語を落とした可能性のある区間が1つあった。
- 配布したファイルと製品のワーカーで同じ音声を測ると、Windows は CER 4.09%・最大メモリ 1,168 MiB、macOS（M1 Max）は CER 4.04%・最大メモリ 1,584 MiB。
- 処理時間（約29分の音声、4 スレッド）は、Windows で 23.2 秒（ReazonSpeech 軽量版は 21.6 秒、+7%）、macOS で 31.7 秒（同 24.3 秒、+31%）。8 スレッドにしても速くならない。
- GPU：Windows に同梱の ONNX Runtime は CPU だけに対応する。macOS の CoreML では、ReazonSpeech 軽量版が約3倍遅くなり、このモデルは読み込みのエラーになった。
- 未測定：相づち、英語の多い会議、性能の低い PC。
