// 会議一覧の「時間」の列。合成の list_meetings の戻り値だけを使い、音声ファイルや会議データには触れない。
async (page) => {
  const check = (condition, message) => { if (!condition) throw Error(message); };
  const results = [];
  const min = 60_000_000;
  const meeting = (id, title, durationUs, offset) => ({ id, title, lifecycle: "recorded", sourceType: "recording", createdAt: Date.parse("2026-12-05T10:00:00+09:00") - offset * 3_600_000, updatedAt: 0, lockVersion: 1, audioDurationUs: durationUs });
  const meetings = [
    meeting("d1", "週次定例（開発チーム）", 83 * min + 45_900_000, 1),
    meeting("d2", "顧客ヒアリング", 23 * min + 45_000_000, 2),
    meeting("d3", "音声を削除した会議", null, 3),
    meeting("d4", "これはとても長い会議名の例です。四半期の事業計画レビューと来期のロードマップ・予算配分・採用計画をまとめて議論した全社横断の定例会議", 125 * min + 30_000_000, 4),
    meeting("d5", "朝会", 15_000_000, 5),
    meeting("d6", "ちょうど1時間", 60 * min, 6),
    meeting("d7", "音声の長さが欠けた会議", undefined, 7),
  ];
  const open = async width => {
    await page.setViewportSize({ width, height: 800 });
    await page.goto("http://127.0.0.1:1420/");
    await page.waitForFunction(() => !!window.__mon);
    await page.evaluate(rows => {
      const bridge = window.__TAURI_INTERNALS__, previous = bridge.invoke.bind(bridge);
      bridge.invoke = async (cmd, args) => cmd === "list_meetings" ? structuredClone(rows) : previous(cmd, args);
    }, meetings);
    await page.getByRole("button", { name: "再読込", exact: true }).click();
    await page.getByRole("button", { name: "朝会", exact: true }).waitFor();
  };
  const cells = async () => page.locator(".meeting-table tbody tr").evaluateAll(rows => rows.map(row => Object.fromEntries([...row.children].map((cell, index) => [index, { visible: cell.querySelector('[aria-hidden="true"]')?.textContent ?? cell.textContent, spoken: cell.querySelector(".sr-only")?.textContent ?? null }]))));

  await open(1280);
  const headers = await page.locator(".meeting-table thead th").allTextContents();
  check(headers.slice(0, 4).join("|") === "会議名|時間|作成日時|状態", `column order: ${headers}`);
  results.push("column order: 時間 sits left of 作成日時");
  const rows = await cells();
  const visible = rows.map(row => row[1].visible), spoken = rows.map(row => row[1].spoken);
  check(JSON.stringify(visible) === JSON.stringify(["1:23:45", "23:45", "—", "2:05:30", "0:15", "1:00:00", "—"]), `visible durations: ${visible}`);
  check(JSON.stringify(spoken) === JSON.stringify(["1時間23分45秒", "23分45秒", "音声の長さなし", "2時間5分30秒", "15秒", "1時間0分0秒", "音声の長さなし"]), `spoken durations: ${spoken}`);
  results.push("hours/minutes format, em dash for missing audio, spoken text");
  const row = page.getByRole("row", { name: /週次定例/ });
  check(/1時間23分45秒/.test(await row.getAttribute("aria-label") ?? "") || await row.getByRole("cell", { name: "1時間23分45秒", exact: true }).count() === 1, "duration cell is not exposed by its spoken name");
  results.push("cell name exposes the spoken duration");
  const wide = await page.locator(".meeting-table-frame").evaluate(el => ({ over: el.scrollWidth - el.clientWidth }));
  check(wide.over <= 0, `table overflows at 1280px: ${wide.over}`);
  results.push("no horizontal scrolling at 1280px");

  for (const width of [375, 400]) {
    await open(width);
    const frame = page.locator(".meeting-table-frame");
    const geometry = await frame.evaluate(el => {
      const table = el.querySelector("table"), name = el.querySelector(".meeting-name").getBoundingClientRect();
      return { client: el.clientWidth, scroll: el.scrollWidth, table: table.getBoundingClientRect().width, nameCell: el.querySelector("tbody td").getBoundingClientRect().width, nameWidth: name.width };
    });
    check(geometry.table >= 720 && geometry.scroll > geometry.client, `${width}px: table does not keep its minimum width: ${JSON.stringify(geometry)}`);
    check(geometry.nameCell >= 150, `${width}px: meeting name column is too narrow: ${JSON.stringify(geometry)}`);
    results.push(`${width}px: minimum table width and readable name column`);
    // 枠はキーボードで焦点を当て、矢印キーでスクロールできる。
    check(await frame.getAttribute("tabindex") === "0" && await frame.getAttribute("role") === "region" && !!await frame.getAttribute("aria-label"), `${width}px: frame is not a labelled focusable region`);
    await page.getByRole("button", { name: "再読込", exact: true }).focus();
    await page.keyboard.press("Tab");
    check(await frame.evaluate(el => document.activeElement === el), `${width}px: Tab does not reach the scrollable frame`);
    // The loop ends as soon as the frame reaches its right edge. The bound only stops a frame that
    // never scrolls; WebKit animates keyboard scrolling in real time, which is slow under parallel load.
    for (let i = 0; i < 400 && await frame.evaluate(el => el.scrollLeft < el.scrollWidth - el.clientWidth - 1); i++) {
      await page.keyboard.press("ArrowRight");
      // The fake clock does not advance WebKit's scrolling animation.
      await page.waitForTimeout(100);
    }
    const end = await frame.evaluate(el => {
      const box = el.getBoundingClientRect(), menu = el.querySelector("tbody tr .meeting-row-actions button, tbody tr td:last-child button").getBoundingClientRect(), pill = el.querySelector(".state-pill").getBoundingClientRect();
      return { left: el.scrollLeft, max: el.scrollWidth - el.clientWidth, menuRight: menu.right, pillRight: pill.right, frameRight: box.right };
    });
    check(end.left > 0 && end.left >= end.max - 1, `${width}px: keyboard did not reach the right edge: ${JSON.stringify(end)}`);
    check(end.menuRight <= end.frameRight + 0.5 && end.pillRight <= end.frameRight + 0.5, `${width}px: state or menu is clipped at the right edge: ${JSON.stringify(end)}`);
    results.push(`${width}px: keyboard scrolls to the state and menu`);
  }
  // 音声ファイルが見つからない会議は、記録の長さがあっても「—」にする（診断と同じ画面で揃える）。
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("http://127.0.0.1:1420/?resilience=1");
  await page.waitForFunction(() => !!window.__mon);
  await page.evaluate(rows => {
    Object.assign(window.__mon.health, { listError: false, draftReadFailure: false, modelListingFailure: false, diagnostics: [{ meetingId: "d1", reason: "audio_missing", message: "合成診断: audio_missing" }] });
    const bridge = window.__TAURI_INTERNALS__, previous = bridge.invoke.bind(bridge);
    bridge.invoke = async (cmd, args) => cmd === "list_meetings" ? structuredClone(rows) : previous(cmd, args);
  }, meetings);
  await page.getByRole("button", { name: "再読込", exact: true }).click();
  const first = page.getByRole("row").filter({ hasText: "週次定例（開発チーム）" });
  await first.getByText("音声なし", { exact: true }).waitFor();
  check(await first.locator("td").nth(1).locator('[aria-hidden="true"]').textContent() === "—", "a meeting with a missing audio file still shows its recorded duration");
  check(await page.getByRole("row").filter({ hasText: "顧客ヒアリング" }).locator("td").nth(1).locator('[aria-hidden="true"]').textContent() === "23:45", "an unaffected meeting lost its duration");
  results.push("missing audio file diagnostic shows an em dash only for that meeting");
  return results;
}
