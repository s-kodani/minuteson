async page => {
  const check = (ok, message) => { if (!ok) throw Error(message); };
  const sidebar = page.locator(".sidebar");
  const rows = page.locator("#job-active-panel .job-list-rows > li");
  const common = page.getByRole("region", { name: "進行中の処理" });
  const launch = async total => {
    await page.getByRole("button", { name: "議事録UI確認", exact: true }).click();
    await page.getByRole("tab", { name: "議事録", exact: true }).click();
    await page.evaluate(total => { Object.assign(window.__mon, { trackMinutesJobs: true, minutesTotalUnits: total }); }, total);
    await page.getByRole("region", { name: "議事録", exact: true }).getByRole("button", { name: "議事録を生成", exact: true }).click();
    await page.locator("dialog[open]").getByRole("button", { name: "議事録を再生成", exact: true }).click();
    await sidebar.getByRole("button", { name: "ジョブ一覧", exact: true }).click();
  };
  const state = (state, completedUnits, errorCode = null) => page.evaluate(({ state, completedUnits, errorCode }) => {
    const data = window.__mon, job = data.jobs.at(-1);
    Object.assign(job, { state, completedUnits, errorCode, updatedAt: Math.max(job.updatedAt + 1, Date.now()) });
    data.emitPlain("analysis-job-changed", structuredClone(job));
  }, { state, completedUnits, errorCode });
  const event = (phase, sequence, options = {}) => page.evaluate(({ phase, sequence, options }) => {
    const data = window.__mon, job = data.jobs.at(-1);
    const { invocationOrder = 1, ...extra } = options;
    data.minutesInvocationStarts ??= {};
    data.minutesInvocationStarts[invocationOrder] ??= job.updatedAt;
    data.emitPlain("minutes-runtime-progress", {
      jobId: job.id, specHash: job.specHash, attempt: job.attempt, unitIndex: job.completedUnits,
      invocation: `run-${invocationOrder}`, invocationOrder, startedAtUtcMs: data.minutesInvocationStarts[invocationOrder],
      sequence, phase, merge: false, backend: "cpu", elapsedMs: sequence * 1000, ...extra,
    });
  }, { phase, sequence, options });
  const percent = async (value, detail) => {
    await rows.locator(`progress[value="${value}"]`).waitFor();
    await common.locator(`.progress-ring[data-value="${value}%"]`).waitFor();
    if (detail) await rows.getByText(detail).waitFor();
    check(await rows.count() === 1 && await sidebar.locator(".job-nav-count").textContent() === "1", "議事録生成が重複しました");
  };
  const inactive = async notice => {
    await page.locator(".toast-host").getByText(notice).first().waitFor();
    await rows.waitFor({ state: "detached" });
    await common.waitFor({ state: "detached" });
  };
  await launch(1);
  await percent(16, /議事録生成 · 待機中/);
  await state("running", 0);
  for (const [phase, sequence, value, detail, options] of [
    ["verifying", 1, 16, /モデルと入力を確認中/],
    ["starting", 2, 33, /エンジンを起動中/],
    ["input", 3, 50, /入力を解析中/],
    ["generating", 4, 66, /本文を生成中 · 全体の経過時間/],
    ["generating", 5, 66, /出力量 600 B/, { outputBytes: 600 }],
    ["generating", 6, 66, /出力量 12.3 KB/, { outputBytes: 12_345 }],
    ["saving", 7, 83, /結果を確認・保存中/],
  ]) {
    await event(phase, sequence, options);
    await percent(value, detail);
  }
  await state("running", 1);
  await percent(99, /議事録生成 · 結果を保存中/);
  await page.evaluate(() => window.__mon.completePlain());
  await inactive(/議事録を保存しました/);

  await page.goto(new URL("?platform=windows", page.url()).href);
  await launch(3);
  await percent(6);
  await state("running", 0);
  await event("generating", 1);
  await percent(25, /本文を生成中 · 全体の経過時間/);
  await state("running", 1);
  await percent(37);
  await event("generating", 1, { invocationOrder: 2, merge: true, outputBytes: 1_234_000 });
  await percent(56, /出力量 1.2 MB/);
  await event("saving", 2, { invocationOrder: 2, merge: true });
  await percent(62, /結果を確認・保存中/);
  await event("verifying", 1, { invocationOrder: 3, merge: true });
  await percent(62, /モデルと入力を確認中/);
  await event("generating", 2, { invocationOrder: 3, merge: true, outputBytes: 30 });
  await event("generating", 3, { invocationOrder: 2, merge: true, outputBytes: 1_240_000 });
  await percent(62, /下書きを統合中 · 出力量 30 B/);
  await state("paused", 1);
  await percent(37, /議事録生成 · 一時停止/);
  await state("queued", 1);
  await percent(37, /議事録生成 · 待機中/);
  await state("running", 1);
  await event("saving", 3, { invocationOrder: 3, merge: true });
  await percent(37, /1 \/ 3 処理単位完了/);
  await event("input", 1, { invocationOrder: 4, merge: true });
  await percent(50, /入力を解析中/);
  await state("interrupted", 1);
  await percent(37, /議事録生成 · 中断/);
  await state("failed", 1, "合成の生成失敗");
  await inactive(/議事録生成：失敗。 合成の生成失敗/);

  await page.reload();
  await launch(1);
  await percent(16);
  await state("cancelled", 0);
  // 取り消しは通知しない。進捗の表示だけが消える。
  await rows.waitFor({ state: "detached" });
  await common.waitFor({ state: "detached" });
  await page.clock.runFor(500);
  check(await page.locator(".toast-host").getByText(/議事録生成を取り消しました/).count() === 0, "議事録生成の取り消しを通知しました");
  return { passed: 7, checks: ["1単位の全工程と最終保存99%", "複数単位と統合の繰り返し", "B・KB・MBの出力量更新とWindows／macOS設定での旧イベント", "一時停止・再開・中断", "古いイベントを拒否", "失敗と取消", "上部とジョブ一覧に同じ操作を1件表示"] };
}
