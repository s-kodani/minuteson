// Production data panels with data-save-browser-fixture.js; no real files.
async page => {
  const results = [], check = (ok, message) => { if (!ok) throw Error(message); };
  const data = () => page.getByRole("region", { name: "データと保存", exact: true });
  const modal = name => page.getByRole("dialog", { name, exact: true });
  const count = command => page.evaluate(c => window.dataFixture.calls.filter(x => x.command === c).length, command);
  const boot = async () => { await page.reload(); await page.getByRole("button", { name: "設定", exact: true }).click(); await data().waitFor(); };
  const restore = () => modal("バックアップから追加復元");
  const chooseRestore = async () => { await data().getByRole("button", { name: "バックアップから追加復元", exact: true }).click(); await restore().waitFor(); };
  const stopTitle = "データ操作の安全な取消を確認", changeTitle = "データ操作の確認内容変更を確認";
  const changeButton = () => data().getByRole("button", { name: "バックアップを作成", exact: true });
  const failedRestore = async () => { await boot(); await chooseRestore(); await page.evaluate(() => window.dataFixture.mode = "stale"); await restore().getByRole("button", { name: "追加して復元", exact: true }).click(); await restore().waitFor({ state: "hidden" }); await page.getByRole("complementary", { name: "通知", exact: true }).getByRole("alert").filter({ hasText: "確認後に" }).waitFor(); };
  await failedRestore(); const old = await page.evaluate(() => JSON.stringify(window.dataFixture.snapshot));
  await changeButton().click(); await modal(changeTitle).waitFor();
  check(await count("select_data_operation") === 1 && (await modal(changeTitle).innerText()).includes("元バックアップは変更しません"), "reselect ran before decision or omitted scope");
  await page.keyboard.press("Escape"); await modal(changeTitle).waitFor({ state: "hidden" });
  check(await page.evaluate(() => JSON.stringify(window.dataFixture.snapshot)) === old && await count("select_data_operation") === 1, "cancel changed native review");
  await page.evaluate(() => window.dataFixture.replacesExisting = true);
  await changeButton().click(); await modal(changeTitle).getByRole("button", { name: "確認内容を変更して選び直す", exact: true }).click(); await modal(changeTitle).waitFor({ state: "hidden" });
  await modal("バックアップの保存先確認").waitFor();
  check(await count("select_data_operation") === 2 && await count("start_data_operation") === 1, "explicit selection duplicated or published backup");
  results.push("changing failed review requires consent; cancel retains exact snapshot, one accepted selection opens a separate backup review");

  await failedRestore(); await changeButton().click(); await modal(changeTitle).waitFor();
  await page.evaluate(() => window.dataFixture.changed({ errorMessage: "確認内容を更新" }));
  await modal(changeTitle).getByRole("button", { name: "確認内容を変更して選び直す", exact: true }).click();
  await page.getByRole("alert").filter({hasText:/データの保存・復元.*変更処理は開始していません/}).waitFor();
  check(await page.getByRole("alert").filter({hasText:"処理を完了できませんでした"}).count()===0, "stale selection failure was duplicated");
  check(await count("select_data_operation") === 1, "changed review accepted stale consent");
  await modal(changeTitle).getByRole("button", { name: "確認を閉じる", exact: true }).click();
  results.push("changed native review invalidates choice before selection without retry");

  await boot(); await chooseRestore(); await page.evaluate(() => window.dataFixture.mode = "delay");
  await restore().getByRole("button", { name: "追加して復元", exact: true }).click();
  const token = await page.evaluate(() => window.dataFixture.snapshot.token);
  const stopButton = data().getByRole("button", { name: "処理を取り消す", exact: true });
  await stopButton.click(); await modal(stopTitle).waitFor(); await page.keyboard.press("Escape"); await modal(stopTitle).waitFor({ state: "hidden" });
  check(await count("cancel_data_operation") === 0 && await page.evaluate(() => window.dataFixture.snapshot.phase === "publishing"), "declined cancellation stopped restore");
  await stopButton.click(); await modal(stopTitle).getByRole("button", { name: "取消を要求して停止を待つ", exact: true }).dblclick();
  await page.waitForFunction(() => window.dataFixture.snapshot.phase === "cancelling");
  for (let i = 0; i < 5; i++) await page.keyboard.press("Escape");
  check(await modal(stopTitle).isVisible() && await count("cancel_data_operation") === 1 && await page.getByRole("navigation", { name: "メインナビゲーション", exact: true }).getByRole("button", { name: "会議一覧", exact: true }).isDisabled(), "stop repeated or unlocked before worker termination");
  await page.evaluate(() => window.dataFixture.complete()); await modal(stopTitle).waitFor({ state: "hidden" });
  check(await page.evaluate(t => window.dataFixture.calls.find(c => c.command === "cancel_data_operation").args.token === t && window.dataFixture.published === 0, token), "stop changed token or published restore");
  results.push("one explicit same-token stop waits for actual worker through repeated Escape before publishing restore");
  await boot(); await chooseRestore(); await page.evaluate(() => { window.dataFixture.mode = "delay"; window.dataFixture.cancelLost = true; });
  await restore().getByRole("button", { name: "追加して復元", exact: true }).click();
  await data().getByRole("button", { name: "処理を取り消す", exact: true }).click(); await modal(stopTitle).getByRole("button", { name: "取消を要求して停止を待つ", exact: true }).click();
  await page.getByRole("alert").filter({hasText:/データの保存・復元.*模擬停止要求の応答喪失/}).waitFor();
  check(await page.getByRole("alert").filter({hasText:"処理を完了できませんでした"}).count()===0, "lost stop acknowledgement was duplicated");
  check(await count("cancel_data_operation") === 1 && await modal(stopTitle).getByRole("button", { name: "取消を要求して停止を待つ", exact: true }).isDisabled(), "lost stop acknowledgement repeated cancellation");
  await modal(stopTitle).getByRole("button", { name: "確認を閉じる", exact: true }).click();
  check(await page.getByRole("navigation", { name: "メインナビゲーション", exact: true }).getByRole("button", { name: "会議一覧", exact: true }).isDisabled(), "uncertain stop removed native write fence");
  await page.evaluate(() => window.dataFixture.complete());
  results.push("lost stop acknowledgement stays visible without replay and leaves native write fence until worker terminates");

  return { passed: results.length, results };
}
