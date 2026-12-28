// 会議が増えても、見えていない一覧や変わっていない一覧を描き直さない。行の描画は作成日時の整形の回数で数える。
async (page, _capturePath, detailUI) => {
  const check = (condition, message) => { if (!condition) throw Error(message); };
  const results = [], total = 40;
  await page.addInitScript(() => {
    window.monRowRenders = 0;
    const format = Date.prototype.toLocaleString;
    Date.prototype.toLocaleString = function (...args) { window.monRowRenders++; return format.apply(this, args); };
  });
  await page.goto("http://127.0.0.1:1420/");
  await page.waitForFunction(() => !!window.__mon);
  await page.evaluate(total => {
    window.monMeetings = Array.from({ length: total }, (_, index) => ({ id: `m${index + 1}`, title: `会議 ${index + 1}`, lifecycle: "recorded", sourceType: "recording", createdAt: 1_700_000_000_000 + index * 60_000, updatedAt: 0, lockVersion: 5, audioDurationUs: 60_000_000 }));
    window.monListReads = 0;
    const bridge = window.__TAURI_INTERNALS__, previous = bridge.invoke.bind(bridge);
    bridge.invoke = async (cmd, args) => {
      if (cmd === "get_meeting") return structuredClone(window.monMeetings.find(meeting => meeting.id === args.id) ?? null);
      if (cmd !== "list_meetings") return previous(cmd, args);
      window.monListReads++;
      return structuredClone(window.monMeetings);
    };
  }, total);
  await detailUI.returnToWindow();
  const last = page.getByRole("button", { name: `会議 ${total}`, exact: true });
  await last.waitFor();
  const settle = () => page.clock.runFor(100);
  const renders = async action => {
    await settle();
    await page.evaluate(() => { window.monRowRenders = 0; });
    await action();
    await settle();
    return page.evaluate(() => window.monRowRenders);
  };
  const reads = () => page.evaluate(() => window.monListReads);

  // 閉じたままのメニューは中身を作らず、開けば従来どおり項目が並ぶ。
  const items = page.locator('.meeting-table .meeting-row-menu [role="menuitem"]');
  check(await items.count() === 0, `closed row menus hold ${await items.count()} items`);
  await page.getByRole("button", { name: "会議 1の操作", exact: true }).click();
  const menu = page.getByRole("menu", { name: "会議 1の操作", exact: true });
  await menu.getByRole("menuitem", { name: "開く", exact: true }).waitFor();
  check(await menu.getByRole("menuitem", { name: "開く", exact: true }).evaluate(item => item === document.activeElement), "the first menu item is not focused");
  await page.keyboard.press("Escape");
  results.push("row menus build their items only when opened");

  // 内容が変わらない読み直しでは描き直さず、変わったら描き直す。
  let before = await reads();
  const unchanged = await renders(() => detailUI.returnToWindow());
  check(await reads() > before, "returning to the window did not reread the list");
  check(unchanged === 0, `an unchanged reread rendered ${unchanged} rows`);
  await page.evaluate(() => { window.monMeetings[1].title = "会議 2 改"; });
  await detailUI.returnToWindow();
  await page.getByRole("button", { name: "会議 2 改", exact: true }).waitFor();
  results.push("an unchanged reread renders no rows; a changed one is shown");

  // 会議を開いている間は、裏の一覧の行を描き直さない。戻ると最新の内容と、元のスクロール位置になる。
  await last.scrollIntoViewIfNeeded();
  const top = () => last.evaluate(button => Math.round(button.getBoundingClientRect().top));
  const position = await top();
  await last.click();
  await page.locator(".topbar h1", { hasText: `会議 ${total}` }).waitFor();
  const hidden = await renders(async () => {
    await page.getByRole("button", { name: "会議名を変更", exact: true }).click();
    await page.getByRole("dialog").getByRole("textbox").fill("描き直しの確認");
    await page.keyboard.press("Escape");
  });
  check(hidden === 0, `the hidden list rendered ${hidden} rows`);
  await page.evaluate(() => { window.monMeetings[2].title = "会議 3 改"; });
  await page.clock.runFor(1100);
  await page.getByRole("button", { name: "会議一覧", exact: true }).click();
  await page.getByRole("button", { name: "会議 3 改", exact: true }).waitFor();
  check(Math.abs(await top() - position) <= 1, `scroll position moved from ${position} to ${await top()}`);
  results.push("a hidden list renders no rows and returns fresh at the same scroll position");
  return results;
}
