// 削除の確認で応答を失っても、ウィンドウを離れずに受付を確かめ直し、警告を残さない。合成IPCだけを使う。
async (page, _capturePath, detailUI) => {
  const check = (ok, message) => { if (!ok) throw Error(message); };
  const audio = await page.evaluate(() => !!window.audioDeletionFixture);
  const target = audio
    ? { fixture: "audioDeletionFixture", item: "既存会議の音声だけを削除" }
    : { fixture: "deletionFixture", item: "既存会議を削除" };
  const warning = page.getByRole("alert").filter({ hasText: "確認の受付を確定できません" });
  const lose = async suppressEvents => {
    await page.reload();
    await page.waitForFunction(name => !!window[name], target.fixture);
    await detailUI.openMeetingRow();
    await page.evaluate(({ name, suppressEvents }) => {
      window[name].reviewLost = true;
      window.dataFixture.suppressEvents = suppressEvents;
    }, { name: target.fixture, suppressEvents });
    await page.getByRole("menuitem", { name: target.item, exact: true }).click();
    // 応答と通知の両方を失った間は、受付が不明であることを知らせる。
    if (suppressEvents) await warning.waitFor();
    await page.locator("dialog[open]").waitFor();
    // 表示を閉じる動きの間は待つ。
    await warning.waitFor({ state: "hidden", timeout: 5000 });
    check(await page.evaluate(() => window.dataFixture.calls.every(c => c.command !== "start_data_operation")), "a recovered review executed a deletion");
  };
  await lose(false);
  await lose(true);
  return { passed: 2, results: [
    "a confirmation verified by events clears the unknown-response warning",
    "losing both the response and the events recovers without leaving the window",
  ] };
}
