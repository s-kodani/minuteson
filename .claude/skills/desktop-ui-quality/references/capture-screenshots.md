# fixture で変更前後を撮る手順

撮影用のスクリプトは、作業のたびに作り直さない。次の形で、ブラウザーの検査の仕組み（`app/tests/browser/regression.spec.mjs`）にそのまま載せる。

1. 撮影用のドライバー（`async (page, capturePath) => { … }` の形の JavaScript）を `output/<作業名>/capture.js` に置く。画面の準備は、既存の検査（例：通知なら `app/tests/job-notifications-browser-check.js`）の `boot`・`start`・`update` と同じ書き方で、fixture（`window.monBrowserFixture`）にデータを入れる。最後に `return ["captured"];` のように、1 件以上の配列を返す（返さないと検査が失敗になる）。
2. `app/tests/browser-suites.mjs` に、一時的な 1 行 `["<名前>", "browser-fixture.js", "../../output/<作業名>/capture.js"],` を足す。この行はコミットしない。
3. `app` で `npx playwright test --grep "<名前>" --project chromium --retries 0` を実行する。変更前は実装の前（または `git stash`）に、変更後は実装の後に、同じドライバーで撮る。ファイル名は環境変数で切り替えると、ドライバーを書き換えずに済む（例：`SHOT=before`、ドライバーの中では `process.env.SHOT`）。
4. 撮り終えたら `git checkout app/tests/browser-suites.mjs` で一時的な行を戻し、`git status` で確かめる。

撮るときの注意：

- `page.screenshot({ path })` の画像は、指定したパスではなく、検査の結果のフォルダー（`output/playwright/results/regression-<名前>-chromium/`）に、ファイル名だけを使って保存される。
- 要素を指定した撮影（`locator.screenshot({ path })`）の画像は、実行したフォルダー（`app/`）からの相対パスに保存される。`app/` の直下に残さない。
- 検査の中の時計は偽物（`page.clock`）で、`page.clock.runFor` はアプリのタイマーしか進めない。トーストや吹き出しの出現のアニメーションは実時間で動くので、`page.waitForTimeout(1000)` で待ってから撮る。待たないと、半透明の途中の状態が写る。
- 通知の領域（`complementary` の「通知」）は、Playwright が「見えない要素」と判定するので、要素を指定して撮れない。`page.screenshot({ clip: { x, y, width, height } })` で範囲を切り出す。範囲は、先に画面全体を 1 枚撮って決める（画面は 1200×900）。
- 通知一覧などのダイアログは、`page.getByRole("dialog", { name: "…" })` を指定して撮れる。
- 撮った画像と結果のフォルダーは、ユーザーに見せたあと、[検証後の後片付け](../../../../AGENTS.md)に従って削除する。
