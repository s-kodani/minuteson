// Production UI with synthetic IPC; no recording or inference is started.
async page => {
  const results = [], check = (ok, message) => { if (!ok) throw Error(message); };
  const open = async (separated = false) => {
    await page.getByRole("button", { name: "会議A", exact: true }).waitFor();
    await page.evaluate(separated => {
      const f = window.monBrowserFixture;
      f.jobs = [];
      if (!separated) {
        f.setSpeakers([]);
        f.setUtterances([
          { id: "speech-a", trackId: "microphone", startUs: 0, endUs: 15000000, recognizedText: "次の点検日は来週です。", effectiveText: "次の点検日は来週です。", attributionState: "unknown", speakerIds: [] },
          { id: "speech-b", trackId: "system", startUs: 20000000, endUs: 25000000, recognizedText: "はい、確認します。", effectiveText: "はい、確認します。", attributionState: "unknown", speakerIds: [] },
        ]);
        f.setSpeakersSeparated(false);
      }
    }, separated);
    await page.getByRole("button", { name: "会議A", exact: true }).click();
    await page.getByRole("button", { name: "解析をやり直す", exact: true }).waitFor();
  };
  const panel = () => page.getByRole("tabpanel", { name: "文字起こし", exact: true });
  const redoTrigger = () => page.getByRole("button", { name: "解析をやり直す", exact: true });
  const redoItem = async name => { await redoTrigger().click(); await page.getByRole("menuitem", { name, exact: true }).click(); };
  const separate = () => ({ click: () => redoItem("話者分離を実行"), isDisabled: () => redoTrigger().isDisabled() });
  const saves = () => page.evaluate(() => window.monBrowserFixture.calls.filter(c => c.command === "save_transcript_draft").length);
  const dialog = name => page.getByRole("dialog", { name, exact: true });

  await open();
  check(await page.getByRole("complementary", { name: "話者一覧", exact: true }).count() === 0, "speaker list shown before separation");
  check(await page.getByRole("button", { name: /話者不明の発言/ }).count() === 0, "unknown filter shown before separation");
  check(await panel().getByText("話者不明", { exact: true }).count() === 0, "unknown speaker label shown before separation");
  results.push("unseparated meeting shows no speaker list, unknown filter or speaker labels");

  await page.getByRole("button", { name: "00:00:00の話者を設定", exact: true }).click();
  let assignment = dialog("00:00:00の話者を設定");
  await assignment.getByRole("textbox", { name: "新しい話者の名前", exact: true }).fill("破棄する名前");
  await assignment.getByRole("button", { name: "追加", exact: true }).click();
  await page.keyboard.press("Escape");
  await page.locator("dialog.speaker-assignment-dialog[open]").waitFor({ state: "hidden" });
  check(await saves() === 0, "adding a speaker saved before the dialog was saved");
  results.push("closing the dialog discards added speakers without saving");

  await page.getByRole("button", { name: "00:00:00の話者を設定", exact: true }).click();
  assignment = dialog("00:00:00の話者を設定");
  const name = assignment.getByRole("textbox", { name: "新しい話者の名前", exact: true });
  await name.fill("佐藤");
  await assignment.getByRole("button", { name: "追加", exact: true }).click();
  assignment = dialog("00:00:00の話者を変更");
  check(await assignment.getByRole("checkbox", { name: "佐藤", exact: true }).isChecked(), "added speaker was not selected");
  check(await assignment.getByRole("textbox", { name: "新しい話者の名前", exact: true }).evaluate(node => node === document.activeElement), "focus did not return to the name field");
  await assignment.getByRole("button", { name: "保存", exact: true }).click();
  await assignment.waitFor({ state: "hidden" });
  await panel().locator(".utterance-meta").first().getByText("佐藤", { exact: true }).waitFor();
  check(await panel().locator(".utterance-meta .speaker-label").count() === 1, "speaker label appeared on an unset utterance");
  check(await page.getByRole("complementary", { name: "話者一覧", exact: true }).count() === 0, "manual speaker revealed the speaker list");
  results.push("manual speaker is saved with the dialog and shown only on its utterance");

  await page.getByRole("button", { name: "00:00:20の話者を設定", exact: true }).click();
  const second = page.locator("dialog.speaker-assignment-dialog[open]");
  await second.getByRole("textbox", { name: "新しい話者の名前", exact: true }).fill("田中");
  await second.getByRole("button", { name: "保存", exact: true }).click();
  await second.waitFor({ state: "hidden" });
  await panel().locator(".utterance-meta").nth(1).getByText("田中", { exact: true }).waitFor();
  results.push("a typed name is added when the dialog is saved");

  await page.getByRole("button", { name: "00:00:20の話者を変更", exact: true }).click();
  await second.getByRole("checkbox", { name: "田中", exact: true }).uncheck();
  await second.getByRole("button", { name: "保存", exact: true }).click();
  await second.waitFor({ state: "hidden" });
  // Read the text handed to the clipboard; the OS may rewrite its line endings.
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { write: async ([item]) => {
    window.monBrowserFixture.copiedText = await (await item.getType("text/plain")).text();
  } } }));
  await page.getByRole("button", { name: "文字起こしをコピー", exact: true }).click();
  await page.getByRole("complementary", { name: "通知", exact: true }).getByRole("status").filter({ hasText: "文字起こしをコピーしました。" }).waitFor();
  check(await page.evaluate(() => window.monBrowserFixture.copiedText) === "[00:00:00] 佐藤：次の点検日は来週です。\n[00:00:20] はい、確認します。", "copy added an unknown speaker");
  results.push("copy names only the speakers set by hand");

  await redoItem("文字起こしを再生成");
  let regeneration = dialog("文字起こしを再生成");
  check(!(await regeneration.textContent()).includes("割り当て直します"), "unseparated regeneration promised reassignment");
  check(await regeneration.getByRole("radiogroup").count() === 0, "regeneration still asks for a speaker count");
  await page.keyboard.press("Escape");
  await regeneration.waitFor({ state: "hidden" });

  await separate().click();
  const guidance = dialog("話者分離のモデルが必要です");
  await guidance.getByRole("button", { name: "モデルの設定を開く", exact: true }).click();
  await page.getByRole("heading", { name: "設定", exact: true }).waitFor();
  check(await page.evaluate(() => !window.monBrowserFixture.calls.some(c => c.command === "separate_speakers")), "missing model still started separation");
  results.push("a missing model explains the settings and opens them without starting");

  await page.reload();
  await open();
  await page.evaluate(() => window.monBrowserFixture.selectDiarizationModel());
  await separate().click();
  const confirmation = dialog("話者分離を実行");
  check(await confirmation.getByRole("radio", { name: "自動", exact: true }).isChecked(), "speaker count did not start automatic");
  await page.setViewportSize({ width: 390, height: 844 });
  check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "confirmation overflows narrow viewport");
  await confirmation.getByRole("radio", { name: "最大3人", exact: true }).check();
  await confirmation.getByRole("button", { name: "話者分離を実行", exact: true }).click();
  await page.waitForFunction(() => !!window.monBrowserFixture.separationRequest);
  check(await page.evaluate(() => window.monBrowserFixture.separationRequest.numSpeakers === 3), "speaker count was not sent");
  await panel().getByRole("button", { name: "話者分離を一時停止", exact: true }).waitFor();
  await panel().getByRole("button", { name: "話者分離を取り消す", exact: true }).click();
  const cancel = dialog("話者分離を取り消す");
  await cancel.getByRole("button", { name: "確認をキャンセル", exact: true }).click();
  check(await separate().isDisabled(), "separation can be started twice");
  check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "narrow actions overflow");
  results.push("separation sends the chosen count and shows its own pause and cancel controls");

  // 解析の工程のエラーは、失敗した処理を見出しにする。
  const notice = text => page.getByRole("complementary", { name: "通知", exact: true }).getByRole("alert").filter({ hasText: text });
  const stop = (speakerSeparation, errorMessage) => page.evaluate(async ({ speakerSeparation, errorMessage }) => {
    const f = window.monBrowserFixture;
    f.jobs = f.jobs.map(job => ({ ...job, state: "failed" }));
    f.analysisFlow = { ...f.analysisFlow, stage: "attention", lockVersion: f.analysisFlow.lockVersion + 1, diarizationJob: speakerSeparation ? f.jobs[0] : null, speakerSeparation, errorMessage };
    await f.emitNotification();
  }, { speakerSeparation, errorMessage });
  await stop(true, "話者を分けられませんでした。");
  await notice("話者分離: 話者を分けられませんでした。").waitFor();
  await page.screenshot({ path: "output/playwright/speaker-separation/error-390.png", animations: "disabled" });
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.screenshot({ path: "output/playwright/speaker-separation/error-1280.png", animations: "disabled" });
  await stop(false, "本文を作れませんでした。");
  await notice("文字起こし: 本文を作れませんでした。").waitFor();
  check(await notice("話者分離: 本文を作れませんでした。").count() === 0, "transcription failure was titled as separation");
  results.push("flow errors are titled by the failed step");

  await page.reload();
  await open();
  await page.evaluate(() => { window.monBrowserFixture.selectDiarizationModel(); window.monBrowserFixture.separationFail = true; });
  await separate().click();
  await dialog("話者分離を実行").getByRole("button", { name: "話者分離を実行", exact: true }).click();
  await notice("話者分離: Error: 模擬話者分離の受付失敗").waitFor();
  results.push("a refused separation is titled as separation");

  await page.setViewportSize({ width: 1200, height: 900 });
  await page.reload();
  await open(true);
  await page.evaluate(() => window.monBrowserFixture.selectDiarizationModel());
  await page.getByRole("complementary", { name: "話者一覧", exact: true }).waitFor();
  await separate().click();
  const redo = dialog("話者分離をやり直す");
  await redo.getByRole("button", { name: "置き換えて実行", exact: true }).waitFor();
  check((await redo.textContent()).includes("話者名は新しい話者に引き継ぎません"), "replacement effect is not explained");
  await page.keyboard.press("Escape");
  await redo.waitFor({ state: "hidden" });
  await redoItem("文字起こしを再生成");
  regeneration = dialog("文字起こしを再生成");
  check((await regeneration.textContent()).includes("保存済みの話者の区間と名前で割り当て直します"), "separated regeneration hides reassignment");
  results.push("separated meetings keep the speaker list and confirm replacement");
  return { passed: results.length, results };
}
