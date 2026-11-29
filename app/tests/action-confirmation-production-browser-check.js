// Production panels, browser-fixture.js IPC only. No native files or models.
async (page, capturePath, detailUI) => {
  const results = [], check = (ok, message) => { if (!ok) throw Error(message); };
  const modal = name => page.getByRole("dialog", { name, exact: true });
  const asr = () => page.getByRole("region", { name: "解析操作", exact: true });
  const diar = () => page.getByRole("region", { name: "話者分離操作", exact: true });
  const calls = command => page.evaluate(c => window.monBrowserFixture.calls.filter(x => x.command === c), command);
  const boot = async () => {
    await page.reload();
    await page.waitForFunction(() => !!window.monBrowserFixture);
    await page.evaluate(() => {
      const f = window.monBrowserFixture;
      f.jobs.push({ ...f.jobs[0], id: "diar-paused", kind: "diarization" }, { ...f.jobs[1], id: "diar-failed", kind: "diarization" });
    });
    await page.locator(".meeting-name").first().click(); await detailUI.openMeetingTools();
    await asr().getByRole("button", { name: "同じ条件で再試行", exact: true }).waitFor(); await detailUI.openDiarization();
  };
  const dismiss = async title => { await page.keyboard.press("Escape"); await modal(title).waitFor({ state: "hidden" }); };
  for (const [kind, panel, trigger, title, command, jobId] of [
    ["ASR", asr, "同じ条件で再試行", "文字起こしの再試行を確認", "retry_transcription", "job-failed"],
    ["diarization", diar, "話者分離を同じ条件で再試行", "話者分離の再試行を確認", "retry_diarization", "diar-failed"],
  ]) {
    await boot(); const button = panel().getByRole("button", { name: trigger, exact: true });
    await button.click(); await modal(title).waitFor();
    check((await modal(title).innerText()).includes(jobId) && (await modal(title).innerText()).includes("現在版"), `${kind} target or preservation omitted`);
    check((await calls(command)).length === 0, `${kind} retry started before acceptance`);
    await dismiss(title); check((await calls(command)).length === 0, `${kind} cancellation retried`);
    await button.click(); await modal(title).getByRole("button", { name: "同じ条件で再試行する", exact: true }).click();
    await modal(title).waitFor({ state: "hidden" });
    const requests = await calls(command);
    check(requests.length === 1 && requests[0].args.request.jobId === jobId && requests[0].args.request.meetingId === "meeting-0" && requests[0].args.request.expectedSpecHash === "b".repeat(64) && !!requests[0].args.request.operationId, `${kind} fixed retry identity changed`);
    check(await page.evaluate(() => window.monBrowserFixture.currentId === "analysis" && window.monBrowserFixture.previousId === null), `${kind} retry published candidate`);
    results.push(`${kind}: cancelled choice is read-only; one explicit retry preserves job, spec, operation and current version`);
  }
  for (const [kind, panel, trigger, title, accept, jobId] of [
    ["ASR", asr, "取消", "文字起こし処理の取消を確認", "処理を取り消す", "job-existing"],
    ["diarization", diar, "話者分離を取消", "話者分離の取消を確認", "話者分離を取り消す", "diar-paused"],
  ]) {
    await boot(); const button = panel().getByRole("button", { name: trigger, exact: true });
    await button.click(); await modal(title).waitFor(); await dismiss(title);
    check((await calls("cancel_analysis_job")).length === 0, `${kind} dismiss cancelled job`);
    await button.click(); await modal(title).getByRole("button", { name: accept, exact: true }).click(); await modal(title).waitFor({ state: "hidden" });
    const requests = await calls("cancel_analysis_job");
    check(requests.length === 1 && requests[0].args.jobId === jobId, `${kind} cancel identity changed`);
    check(await page.evaluate(() => window.monBrowserFixture.currentId === "analysis"), `${kind} cancel deleted head`);
    results.push(`${kind}: cancellation requires explicit decision and retains recording/current version`);
  }
  await boot(); await page.evaluate(() => window.monBrowserFixture.lostRetryResponse = true);
  await asr().getByRole("button", { name: "同じ条件で再試行", exact: true }).click();
  const retryTitle = "文字起こしの再試行を確認";
  await modal(retryTitle).getByRole("button", { name: "同じ条件で再試行する", exact: true }).click();
  await modal(retryTitle).getByRole("alert").waitFor();
  check((await calls("retry_transcription")).length === 1 && await modal(retryTitle).getByRole("button", { name: "同じ条件で再試行する", exact: true }).isDisabled(), "lost retry replayed or claimed cancellation");
  check(await page.evaluate(() => window.monBrowserFixture.jobs.filter(j => j.retryOfJobId === "job-failed").length === 1), "lost retry discarded committed job");
  await dismiss(retryTitle); check((await calls("retry_transcription")).length === 1, "closing lost retry repeated action");
  results.push("lost retry acknowledgement retains one committed job and visible uncertainty, without replay");

  await boot(); await diar().getByText("sherpa-onnx 設定（端末内に保存）", { exact: true }).click();
  const threads = diar().getByRole("spinbutton", { name: "話者分離CPUスレッド数", exact: true });
  await threads.fill("6"); await diar().getByRole("button", { name: "話者分離設定を再読込", exact: true }).click();
  const settingsTitle = "話者分離設定の入力破棄を確認"; await modal(settingsTitle).waitFor();
  await page.clock.runFor(900); check((await calls("save_diarization_preferences")).length === 0, "diarization autosave ran during discard choice");
  await dismiss(settingsTitle); check(await threads.inputValue() === "6", "cancel discarded diarization settings");
  await threads.fill("7"); await diar().getByRole("button", { name: "話者分離設定を再読込", exact: true }).click();
  await modal(settingsTitle).getByRole("button", { name: "入力を破棄して再読込する", exact: true }).click(); await modal(settingsTitle).waitFor({ state: "hidden" });
  check(await threads.inputValue() === "4" && (await calls("save_diarization_preferences")).length === 0, "explicit reload saved discarded input");
  results.push("diarization discard pauses autosave; cancel preserves input, explicit reload uses saved settings");

  return { passed: results.length, results };
}
