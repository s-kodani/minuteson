async (page, capturePath) => {
  const ranges = [
    { trackId: "microphone", startUs: 3_000_000, endUs: 7_000_000, reason: "repetition_in_whole_input" },
    { trackId: "microphone", startUs: 15_000_000, endUs: 18_000_000, reason: "repetition_after_recovery" },
  ];
  const setRanges = (ranges, empty = false) => page.evaluate(
    ({ ranges, empty }) => window.monBrowserFixture.setRecognitionReview(ranges, empty), { ranges, empty },
  );
  const results = [];
  const check = (condition, message) => { if (!condition) throw Error(message); };
  const warning = page.getByRole("button", { name: "文字起こしの注意事項を開く" });
  const popup = page.getByRole("dialog", { name: "文字起こしの注意事項" });
  const search = page.getByRole("searchbox", { name: "発言を検索" });
  const capture = name => page.screenshot({ path: capturePath(`transcript-warning-${name}.png`) });
  const waitForReviewLog = (total, unavailable, unknown) => page.waitForFunction(([total, unavailable, unknown]) =>
    window.monBrowserFixture.calls.some(c => c.command === "record_transcript_review"
      && c.args.meetingId === "meeting-0" && c.args.rangeCount === total
      && c.args.unavailableCount === unavailable && c.args.unknownCount === unknown),
  [total, unavailable, unknown]);
  await page.setViewportSize({ width: 1280, height: 800 });
  const row = page.locator(".meeting-table tbody tr").filter({ hasText: "会議A" }).first();
  await row.locator(".meeting-row-actions > button").click();
  await row.getByRole("menuitem", { name: "開く", exact: true }).click();
  await search.waitFor();
  await warning.waitFor({ state: "hidden" });
  await capture("none");

  await setRanges(ranges);
  await warning.waitFor();
  await waitForReviewLog(2, 0, 0);
  check(await warning.evaluate(button => {
    const field = button.closest(".info-shell").nextElementSibling;
    return !!field?.querySelector("input[type=search]") && field.nextElementSibling?.getAttribute("aria-label") === "文字起こしをコピー";
  }), "warning, search and copy are not adjacent in that order");
  // 幅が狭くても、⚠・検索・コピーは1行に並び、件数は見出しの横に残る。
  const box = locator => locator.evaluate(element => { const r = element.getBoundingClientRect(); return { x: r.x, right: r.right, middle: r.y + r.height / 2 }; });
  for (const width of [1280, 960, 390]) {
    await page.setViewportSize({ width, height: 800 });
    const [icon, field, copy, title, total] = await Promise.all([warning, search,
      page.getByRole("button", { name: "文字起こしをコピー", exact: true }),
      page.getByRole("heading", { name: "発言一覧", exact: true }),
      page.locator(".transcript-primary-heading .transcript-count")].map(box));
    check([icon, copy].every(item => Math.abs(item.middle - field.middle) <= 2) && icon.right <= field.x && field.right <= copy.x,
      `${width}: warning, search and copy are not on one row in order`);
    check(Math.abs(total.middle - title.middle) <= 2 && total.x >= title.right && total.x - title.right <= 16,
      `${width}: count is not beside the heading`);
    // アプリの最小幅（960px）までは、注意事項があっても操作が1行に収まる。
    if (width >= 960) {
      const last = await box(page.getByRole("button", { name: "解析の実行", exact: true }));
      check(Math.abs(last.middle - field.middle) <= 2, `${width}: header actions wrapped to a second row`);
    }
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  check(await search.evaluate(input => !!input.closest(".transcript-primary-heading")
    && !!document.querySelector(".transcript-main").firstElementChild.querySelector(".utterance-list")),
    "the search field left the heading row or content appeared above the utterances");
  check(!await popup.isVisible(), "warning popup starts open");
  await capture("closed");
  await warning.hover();
  await page.clock.runFor(250);
  await popup.getByText(/同じ発言が繰り返し文字起こしされた可能性/).waitFor();
  await popup.getByText(/この区間は文字起こしできませんでした/).waitFor();
  await capture("ranges");
  // Playwright WebKit on Windows may omit Web Audio. Give the synthetic
  // playback transport a silent destination so both engines can verify IPC.
  await page.evaluate(() => {
    if (typeof window.AudioContext === "function") return;
    window.AudioContext = class {
      currentTime = 0;
      destination = {};
      async resume() {}
      async close() {}
      createBuffer(_channels, frames) { return { getChannelData: () => new Float32Array(frames) }; }
      createBufferSource() { return { connect() {}, start() {}, stop() {}, disconnect() {} }; }
    };
  });
  const play = popup.getByRole("button", { name: "00:00:03–00:00:07の音声を再生", exact: true });
  await play.click();
  await page.waitForFunction(() => window.monBrowserFixture.calls.some(c => c.command === "prepare_meeting_playback"
    && c.args.request.startReference?.startUs === 3_000_000 && c.args.request.startReference?.endUs === 7_000_000));
  await page.keyboard.press("Escape");
  await popup.waitFor({ state: "hidden" });
  check(await warning.evaluate(button => document.activeElement === button), "Escape did not restore focus");
  await warning.press("Enter");
  await popup.waitFor();
  await page.keyboard.press("Tab");
  check(await play.evaluate(button => document.activeElement === button), "Tab did not reach playback");
  await page.keyboard.press("Escape");
  await popup.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "先頭へ", exact: true }).click();
  await warning.tap();
  await popup.waitFor();
  await warning.tap();
  await popup.waitFor({ state: "hidden" });
  await warning.tap();
  await popup.waitFor();
  await search.tap({ position: { x: 12, y: 12 } });
  await popup.waitFor({ state: "hidden" });
  results.push("warning precedes copy and leaves search at the top; hover, tap, Escape, keyboard playback and exact interval work");
  await page.setViewportSize({ width: 400, height: 800 });
  await warning.press("Space");
  await popup.waitFor();
  check(await popup.evaluate(element => {
    const rect = element.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= document.documentElement.clientWidth && rect.top >= 0 && rect.bottom <= window.innerHeight;
  }), "warning popup extends outside the narrow viewport");
  await page.keyboard.press("Escape");
  await page.setViewportSize({ width: 1280, height: 800 });
  results.push("popup stays within the narrow viewport");

  // 先に古い注意事項を消す。残ったままだと、消える前のボタンを押してしまい、開いた表示が一緒に消える。
  await setRanges([]);
  await warning.waitFor({ state: "hidden" });
  await page.evaluate(() => {
    window.monBrowserFixture.failDraftRead = true;
    return window.monBrowserFixture.emitTranscriptChange();
  });
  await warning.waitFor();
  await warning.press("Enter");
  const reload = popup.getByRole("button", { name: "文字起こしを再読込" });
  await reload.waitFor();
  await capture("draft");
  await page.evaluate(() => { window.monBrowserFixture.failDraftRead = false; });
  await reload.click();
  await warning.waitFor({ state: "hidden" });
  check(!await popup.isVisible(), "the recovered draft left a popup open");
  results.push("draft read failure offers reload through the warning, which clears after recovery");

  await setRanges([{ ...ranges[0], reason: "unknown" }, { ...ranges[1], endUs: 3_600_000_001 }]);
  await waitForReviewLog(2, 1, 1);
  await warning.waitFor({ state: "hidden" });
  await setRanges([ranges[1]], true);
  await warning.press("Enter");
  await popup.getByText(/文字起こしできた発言がありません/).waitFor();
  check(!await page.locator(".transcript-body-edit").count(), "review marker became recognized speech");
  await capture("empty");
  results.push("all-unrecognized results report empty output without inventing utterances");

  await page.evaluate(() => {
    window.monBrowserFixture.deletedAudioMeetingIds = ["meeting-0"];
    window.dispatchEvent(new Event("focus"));
  });
  await waitForReviewLog(1, 1, 0);
  await warning.waitFor({ state: "hidden" });
  await popup.waitFor({ state: "hidden" });
  results.push("unknown reasons and unplayable ranges are omitted and their counts go to internal logging");
  return { passed: results.length, results };
}
