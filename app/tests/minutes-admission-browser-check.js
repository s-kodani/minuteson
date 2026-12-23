async page => {
  const check = (ok, message) => { if (!ok) throw Error(message); };
  const panel = () => page.getByRole("region", { name: "議事録", exact: true });
  const sidebar = page.locator(".sidebar");
  const common = page.getByRole("region", { name: "進行中の処理" });
  const rows = page.locator("#job-active-panel .job-list-rows > li");
  const open = async () => {
    await page.getByRole("button", { name: "議事録UI確認", exact: true }).click();
    await page.getByRole("tab", { name: "議事録", exact: true }).click();
    await panel().getByRole("button", { name: "議事録を生成", exact: true }).waitFor();
  };
  const dialog = page.locator("dialog[open]");
  const start = async () => {
    // Toasts sit at the top right of the main panel, over 議事録を生成 in the minutes tab.
    await page.evaluate(async () => { const { toasts } = await import("/src/toast.tsx"); for (const notice of toasts.getSnapshot()) toasts.dismiss(notice.key, notice.id); });
    await panel().getByRole("button", { name: "議事録を生成", exact: true }).click();
    await dialog.getByRole("button", { name: "議事録を再生成", exact: true }).click();
    await dialog.waitFor({ state: "hidden" });
  };
  const changeJob = state => page.evaluate(state => {
    const data = window.__mon, job = data.jobs.at(-1);
    job.state = state; job.updatedAt++;
    data.emitPlain("analysis-job-changed", structuredClone(job));
  }, state);
  const showJobs = () => sidebar.getByRole("button", { name: "ジョブ一覧", exact: true }).click();
  const showMeetings = () => sidebar.getByRole("button", { name: "会議一覧", exact: true }).click();
  const oneJob = async label => {
    await rows.getByText(label).waitFor();
    check(await rows.count() === 1, "ジョブ一覧に同じ操作が複数表示されました");
    check(await common.locator(".progress-ring").count() === 1, "上部表示に操作が重複しました");
    check(await sidebar.locator(".job-nav-count").textContent() === "1", "進行中の操作数が1件ではありません");
  };
  const calls = () => page.evaluate(() => window.__mon.plainCalls.filter(c => c.cmd === "start_markdown_minutes_generation"));

  await open();
  await page.evaluate(() => { Object.assign(window.__mon, { startMode: "held", trackMinutesJobs: true, hideMinutesJobs: true }); });
  await start();
  await page.waitForFunction(() => typeof window.__mon.startRelease === "function");
  check(await page.evaluate(() => window.__mon.jobs.length === 0), "preparation was represented as an accepted job");
  check(await sidebar.getByRole("button", { name: "設定", exact: true }).isEnabled(), "settings remain globally locked");
  await showJobs();
  await oneJob("議事録生成 · 開始準備中");
  check(await rows.getByRole("progressbar").getAttribute("value") === null, "受付前の開始準備に進捗率が表示されました");
  check(await common.locator(".progress-ring").getAttribute("data-spinning") === "true", "開始準備中の上部表示が不定進捗になりませんでした");
  await showMeetings();
  await open();
  check(await panel().getByRole("button", { name: "議事録を生成", exact: true }).isDisabled(), "remount allowed duplicate admission");
  await showJobs();
  await page.evaluate(() => { window.__mon.startMode = "success"; window.__mon.startRelease(); });
  await oneJob(/議事録生成 · 待機中/);
  await rows.locator('progress[value="6"]').waitFor();
  await common.locator('.progress-ring[data-value="6%"]').waitFor();
  check((await calls()).length === 1, "admission was duplicated");
  await page.evaluate(() => { window.__mon.hideMinutesJobs = false; });
  await changeJob("running");
  await oneJob(/議事録生成 · 解析中/);

  await page.reload();
  await open();
  await page.evaluate(() => { Object.assign(window.__mon, { startMode: "held-after-commit", trackMinutesJobs: true }); });
  await start();
  await page.waitForFunction(() => typeof window.__mon.startRelease === "function");
  await showJobs();
  await changeJob("running");
  await oneJob(/議事録生成 · 解析中/);
  await page.evaluate(() => window.__mon.startRelease());
  await oneJob(/議事録生成 · 解析中/);

  await page.reload();
  await open();
  await page.evaluate(() => { Object.assign(window.__mon, { startMode: "failure", trackMinutesJobs: true }); });
  await start();
  await page.getByText(/合成の生成受付失敗/).first().waitFor();
  check(await common.count() === 0, "受付失敗後に準備中表示が残りました");
  await page.evaluate(() => { Object.assign(window.__mon, { startMode: "lost", hideMinutesJobs: true }); });
  await start();
  await page.getByText(/合成の生成開始応答喪失/).first().waitFor();
  check(await common.count() === 0, "応答喪失後に準備中表示が残りました");
  await page.evaluate(() => { window.__mon.startMode = "success"; });
  await start();
  await showJobs();
  await oneJob(/議事録生成 · 待機中/);
  const retries = (await calls()).map(call => call.args.request.input.operationId);
  check(retries.length === 3 && retries.every(id => id === retries[0]), "同条件の再試行で操作IDが変わりました");
  check(await page.evaluate(() => window.__mon.jobs.length === 1), "応答喪失後の再試行でジョブが二重に作成されました");
  return { passed: 5, checks: ["開始準備中に画面を移動", "受付応答で一覧反映まで待機表示を継続", "一覧の実行状態を後着の応答で巻き戻さない", "受付失敗を表示", "受付応答喪失後は同じ操作IDで再試行"] };
}
