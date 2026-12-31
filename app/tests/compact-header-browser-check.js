// 会議詳細と会議一覧の上部（#370）。本番の画面と合成の IPC だけを使い、会議データ・音声には触れない。
async (page, capturePath, detailUI) => {
  const results = [], check = (ok, message) => { if (!ok) throw Error(message); };
  const origin = new URL(page.url()).origin;
  // macOS の WebKit は、素の Tab ではボタンに移らない。
  const webkit = page.context().browser().browserType().name() === "webkit";
  const tabKey = webkit ? "Alt+Tab" : "Tab", backKey = webkit ? "Alt+Shift+Tab" : "Shift+Tab";
  const formats = "WAV・MP3・AAC/ALAC M4A・FLACを選択、または1件ドロップ";
  const box = locator => locator.evaluate(element => { const r = element.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height, right: r.right, bottom: r.bottom, middle: r.y + r.height / 2 }; });
  const sameRow = (a, b) => Math.abs(a.middle - b.middle) <= 2;
  const open = async ({ width = 1280, height = 800 } = {}) => {
    await page.setViewportSize({ width, height });
    await page.goto(`${origin}/`);
    await page.waitForFunction(() => !!window.monVoiceFixture);
    await page.getByRole("button", { name: "会議A", exact: true }).waitFor();
    await page.evaluate(() => {
      const f = window.monBrowserFixture;
      f.jobs = [];
      f.tags.seed({ "meeting-0": ["定例"] });
      // 一覧・診断・タグの読み取りを数え、失敗と保留を切り替えられるようにする。
      const bridge = window.__TAURI_INTERNALS__, original = bridge.invoke.bind(bridge);
      window.header = { reads: 0, failList: false, failDiagnostics: false, hold: false, release: [], selections: 0 };
      bridge.invoke = async (command, args) => {
        // ファイル選択は開かず、選択をやめた状態を返す。
        if (command === "select_audio_import") { window.header.selections++; return original("get_audio_import"); }
        if (command === "list_meetings") {
          window.header.reads++;
          if (window.header.failList) throw Error("模擬の一覧取得失敗");
          if (window.header.hold) await new Promise(resolve => window.header.release.push(resolve));
        }
        if (command === "get_meeting_list_diagnostics" && window.header.failDiagnostics) throw Error("模擬の診断取得失敗");
        return original(command, args);
      };
    });
    await detailUI.returnToWindow();
    await page.locator(".tag-filter-chip").first().waitFor();
    await page.clock.runFor(1100);
    await page.mouse.move(1, 1);
  };
  const reads = () => page.evaluate(() => window.header.reads);
  const settle = () => page.clock.runFor(1100);
  const openMeeting = async () => {
    await page.getByRole("button", { name: "会議A", exact: true }).click();
    await page.getByRole("searchbox", { name: "発言を検索", exact: true }).waitFor();
    await page.getByRole("button", { name: "解析の実行", exact: true }).waitFor();
    await settle();
  };

  // 会議一覧の見出しの行。
  const importButton = page.getByRole("button", { name: "音声を取り込む", exact: true });
  const select = page.getByRole("button", { name: "選択", exact: true });
  const tip = page.getByRole("tooltip");
  await open();
  for (const width of [1280, 960]) {
    await page.setViewportSize({ width, height: 640 });
    const field = await box(page.locator(".meeting-search")), imported = await box(importButton), selected = await box(select), table = await box(page.locator(".meeting-table-frame"));
    check(sameRow(field, imported) && sameRow(field, selected), `${width}: search and actions are not on one row`);
    check(field.right < imported.x && imported.right < selected.x && Math.abs(selected.right - table.right) <= 1, `${width}: actions are not at the end of the search row`);
  }
  check(await page.getByRole("button", { name: "再読込", exact: true }).count() === 0, "the reload button remains");
  check(!await tip.isVisible() && await page.getByText(formats, { exact: true }).isVisible() === false, "format description is always shown");
  check(await importButton.getAttribute("aria-describedby") === await page.locator(".import-tip").getAttribute("id"), "import button is not described by the formats");
  check(await page.getByRole("button", { name: /取り込める.*説明/ }).count() === 0, "an extra info button was added");
  results.push("the search row holds import and select at 1280 and 960, without a reload button or a permanent description");

  // 吹き出し：マウス、キーボード、Esc、ショートカット、画面の端、無効なとき、ドラッグ中。
  await importButton.hover();
  await page.clock.runFor(400);
  await tip.waitFor();
  check(await tip.textContent() === formats, "tooltip text is wrong");
  const shown = await box(tip), anchor = await box(importButton);
  check(shown.x >= 8 && shown.right <= 960 - 8 && shown.y >= anchor.bottom, `tooltip leaves the window: ${JSON.stringify(shown)}`);
  check(shown.height < 40, `tooltip wraps although the window has room: ${JSON.stringify(shown)}`);
  await tip.hover();
  await page.clock.runFor(400);
  check(await tip.isVisible(), "tooltip closes while the pointer is on it");
  await page.mouse.move(1, 300);
  await page.clock.runFor(400);
  await tip.waitFor({ state: "hidden" });
  await select.focus();
  await page.keyboard.press(backKey);
  await tip.waitFor();
  check(await importButton.evaluate(element => element === document.activeElement), "keyboard focus did not reach import");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "hidden" });
  check(await importButton.evaluate(element => element === document.activeElement), "Escape moved focus from import");
  await page.keyboard.press(tabKey);
  await page.keyboard.press(backKey);
  await tip.waitFor();
  await page.keyboard.press(`${detailUI.primaryModifier}+f`);
  await tip.waitFor({ state: "hidden" });
  check(await page.getByRole("searchbox", { name: "会議名を検索", exact: true }).evaluate(element => element === document.activeElement), "an open tooltip blocked the search shortcut");
  await importButton.hover();
  await page.clock.runFor(400);
  await tip.waitFor();
  await importButton.click();
  await page.waitForFunction(() => window.header.selections === 1 && !document.querySelector("dialog[open]"));
  await page.clock.runFor(400);
  check(!await tip.isVisible(), "the tooltip remains after choosing the button");
  await page.mouse.move(1, 300);
  // 取り消しでフォーカスが戻った後は、マウスを離せば閉じる。ほかのアプリから戻っても出さない
  // （WebKit は、戻されたフォーカスをキーボードのフォーカス表示として扱う）。
  await importButton.hover();
  await page.clock.runFor(400);
  await tip.waitFor();
  await page.mouse.move(1, 300);
  await page.clock.runFor(400);
  check(!await tip.isVisible(), "the tooltip remains after the pointer leaves a clicked button");
  await importButton.evaluate(element => { element.blur(); element.focus(); });
  await page.clock.runFor(400);
  check(!await tip.isVisible(), "returning to the window shows the tooltip of a clicked button");
  await select.focus();
  await page.keyboard.press(backKey);
  await tip.waitFor();
  await page.keyboard.press(tabKey);
  await tip.waitFor({ state: "hidden" });
  await page.setViewportSize({ width: 390, height: 844 });
  await importButton.hover();
  await page.clock.runFor(400);
  await tip.waitFor();
  const narrow = await box(tip);
  check(narrow.x >= 8 && narrow.right <= 390 - 8, `tooltip leaves the narrow window: ${JSON.stringify(narrow)}`);
  await page.evaluate(() => window.monBrowserFixture.emitTranscriptChange("tauri://drag-enter", { paths: ["/synthetic/meeting.wav"], position: { x: 100, y: 300 } }));
  await page.locator(".audio-drop-overlay").waitFor();
  await tip.waitFor({ state: "hidden" });
  await page.evaluate(() => window.monBrowserFixture.emitTranscriptChange("tauri://drag-leave", {}));
  await page.locator(".audio-drop-overlay").waitFor({ state: "detached" });
  await page.mouse.move(1, 1);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.evaluate(() => window.monBrowserFixture.changeRecording({ phase: "recording", elapsedMs: 1000, meetingId: "meeting-1", sessionId: "synthetic-session", errorMessage: null, microphoneConnected: true, systemAudioConnected: true }));
  await page.waitForFunction(() => document.querySelector(".import-entry button.secondary")?.disabled);
  const disabledBox = await box(importButton);
  await page.mouse.move(disabledBox.x + disabledBox.width / 2, disabledBox.middle);
  await page.clock.runFor(400);
  await tip.waitFor();
  results.push("tooltip follows pointer and keyboard, closes on Escape, shortcuts, click and file drag, stays in the window and works while disabled");

  // 選択の表示中と、狭い幅の折り返し。
  await open({ width: 390, height: 844 });
  await select.click();
  const stop = page.getByRole("button", { name: "選択をやめる", exact: true });
  await stop.waitFor();
  check((await box(stop)).right <= 390 && await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "list heading overflows at 390px");
  await page.keyboard.press("Escape");
  await select.waitFor();
  check(await select.evaluate(element => element === document.activeElement), "leaving selection did not restore focus to the heading button");
  results.push("selection starts and ends from the heading and wraps within 390px");

  // 「選択をすべて外す」は見出しのすぐ右。
  await open();
  await page.locator(".tag-filter-chip").filter({ hasText: "定例" }).click();
  const label = await box(page.locator(".tag-filter-label")), clear = await box(page.getByRole("button", { name: "選択をすべて外す", exact: true }));
  check(sameRow(label, clear) && clear.x - label.right >= 0 && clear.x - label.right <= 12, `clear button is away from its heading: ${clear.x - label.right}`);
  results.push("clear-all sits right after the tag filter heading");

  // 自動の読み直し。
  const nav = name => page.locator(".sidebar").getByRole("button", { name, exact: true }).click();
  const focusWindow = () => page.evaluate(async () => {
    window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
    await window.monBrowserFixture.emitWindowFocus();
  });
  const readsFor = async action => {
    await settle();
    const before = await reads();
    await action();
    await page.clock.runFor(300);
    return await reads() - before;
  };
  await open();
  for (const screen of ["ジョブ一覧", "設定", "ボイス一覧"]) {
    await nav(screen);
    check(await readsFor(focusWindow) === 0, `${screen}: window focus reloaded a hidden meeting list`);
    check(await readsFor(() => nav("会議一覧")) === 1, `${screen}: returning to the list did not reload it once`);
  }
  check(await readsFor(focusWindow) === 1, "window focus did not reload the list exactly once");
  const again = await reads();
  await focusWindow();
  check(await reads() === again, "a second window focus within a second reloaded the list");
  await openMeeting();
  // 開いて閉じるだけでは読み直さない。開いている間の変更は meeting-list-load で確かめる。
  check(await readsFor(() => nav("会議一覧")) === 0, "closing an unchanged meeting reloaded the list");
  await settle();
  await page.evaluate(() => { window.header.hold = true; });
  const pending = await reads();
  await focusWindow();
  await settle();
  await focusWindow();
  check(await reads() === pending + 1, "a reload overlapped the one in progress");
  await page.evaluate(() => { window.header.hold = false; window.header.release.splice(0).forEach(resolve => resolve()); });
  results.push("list reloads once on return from other screens and on window focus, not on closing a meeting, never overlapping");

  // 取得に失敗したときだけ「再読込」。
  const reload = page.getByRole("button", { name: "再読込", exact: true });
  const failure = page.locator(".meeting-list-notice").filter({ hasText: "会議一覧を取得できませんでした。" });
  const unread = page.locator(".meeting-list-notice").filter({ hasText: "会議の利用状態を取得できませんでした。再読込してください。" });
  await open();
  await page.evaluate(() => { window.header.failList = true; });
  await detailUI.returnToWindow();
  await failure.waitFor();
  check(await failure.getByRole("button", { name: "再読込", exact: true }).count() === 1, "a failed list read offers no reload");
  await page.evaluate(() => { window.header.failList = false; window.header.failDiagnostics = true; });
  await reload.click();
  await failure.waitFor({ state: "detached" });
  await unread.waitFor();
  await page.evaluate(() => { window.header.failDiagnostics = false; });
  await unread.getByRole("button", { name: "再読込", exact: true }).click();
  await unread.waitFor({ state: "detached" });
  check(await reload.count() === 0, "reload remains after recovery");
  await page.evaluate(() => { window.header.failList = true; });
  await detailUI.returnToWindow();
  await failure.waitFor();
  await page.evaluate(() => { window.header.failList = false; });
  await detailUI.returnToWindow();
  await failure.waitFor({ state: "detached" });
  results.push("reload appears only after a failed read and a later window focus also recovers");

  // 会議名の編集ボタン。
  await open();
  await openMeeting();
  const edit = page.getByRole("button", { name: "会議名を変更", exact: true });
  const editBox = await box(edit);
  const titleSize = await page.locator(".topbar-title h1").evaluate(element => parseFloat(getComputedStyle(element).lineHeight));
  check(editBox.width === titleSize && editBox.height === titleSize, `edit button ${editBox.width}x${editBox.height} does not match the title ${titleSize}`);
  for (const [dx, dy] of [[-15, 0], [15, 0], [0, -15], [0, 15]]) {
    check(await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.closest("button")?.getAttribute("aria-label") === "会議名を変更", [editBox.x + editBox.width / 2 + dx, editBox.middle + dy]), `edit hit area is smaller than 32px at ${dx},${dy}`);
  }
  await edit.focus();
  await page.keyboard.press(backKey);
  await page.keyboard.press(tabKey);
  check(await edit.evaluate(element => element === document.activeElement && getComputedStyle(element).outlineStyle !== "none"), "edit button focus is not visible");
  results.push("title edit button matches the title text size with a 32px hit area and visible focus");

  // 発言の検索欄。
  const search = page.getByRole("searchbox", { name: "発言を検索", exact: true });
  const copy = page.getByRole("button", { name: "文字起こしをコピー", exact: true });
  const count = page.locator(".transcript-primary-heading .transcript-count");
  const titleHeading = page.getByRole("heading", { name: "発言一覧", exact: true });
  const besideTitle = (total, title) => sameRow(total, title) && total.x >= title.right && total.x - title.right <= 16;
  for (const width of [1280, 960]) {
    await page.setViewportSize({ width, height: 640 });
    const field = await box(search), button = await box(copy), total = await box(count), title = await box(titleHeading);
    check(sameRow(field, button) && sameRow(field, title), `${width}: search is not on the action row`);
    check(besideTitle(total, title) && total.right < field.x, `${width}: count is not beside the heading`);
    check(field.right <= button.x && button.x - field.right <= 9, `${width}: search is not immediately left of copy`);
    check(field.height === button.height, `${width}: search ${field.height}px does not match the button ${button.height}px`);
  }
  check(await page.locator(".transcript-main input[type=search]").count() === 0, "a second search row remains");
  await search.fill("点検");
  check(await count.textContent() === "1 / 2 発言", "count does not follow the search");
  await search.fill("");
  await page.setViewportSize({ width: 390, height: 844 });
  const field = await box(search), button = await box(copy), separate = await box(page.getByRole("button", { name: "解析の実行", exact: true }));
  check(sameRow(field, button) && field.right <= button.x && button.x - field.right <= 9 && field.height === button.height, "narrow search left the copy button");
  check(field.bottom <= separate.y && separate.right <= 390, "narrow actions are not below the search row");
  check(besideTitle(await box(count), await box(titleHeading)), "narrow count left the heading");
  check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "transcript actions overflow at 390px");
  results.push("count sits beside the heading, search sits left of copy at the button height, and both stay on one row at 390px");

  // 話者のモーダルの「声」。
  await open();
  await openMeeting();
  check(await page.getByText("声の登録・照合", { exact: true }).count() === 0, "the retired voice panel remains");
  await page.getByRole("button", { name: "田中を編集", exact: true }).click();
  const speakerDialog = page.getByRole("dialog", { name: "話者の編集", exact: true });
  const voice = speakerDialog.getByRole("heading", { name: "声", exact: true });
  const info = page.getByRole("button", { name: "声の説明を開く", exact: true });
  const close = page.getByRole("button", { name: "声の説明を閉じる", exact: true });
  check(sameRow(await box(voice), await box(info)), "voice heading and its info button are not on one row");
  await info.click();
  await close.waitFor();
  await close.click();
  check(await speakerDialog.isVisible(), "closing the info popover closed the speaker modal");
  await page.keyboard.press("Escape");
  await speakerDialog.waitFor({ state: "hidden" });
  results.push("the voice heading in the speaker modal keeps its info button on the same row");

  await page.screenshot({ path: capturePath("compact-header.png") });
  return { passed: results.length, results };
}
