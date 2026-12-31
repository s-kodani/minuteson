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
    window.monDiagnosticReads = 0;
    window.monTagReads = 0;
    window.monRecovered = null;
    window.monFlowOutput = "analysis";
    const bridge = window.__TAURI_INTERNALS__, previous = bridge.invoke.bind(bridge);
    bridge.invoke = async (cmd, args) => {
      if (cmd === "get_meeting") return structuredClone(window.monMeetings.find(meeting => meeting.id === args.id) ?? null);
      if (cmd === "rename_meeting") {
        const meeting = window.monMeetings.find(meeting => meeting.id === args.id);
        Object.assign(meeting, { title: args.title, updatedAt: meeting.updatedAt + 1, lockVersion: meeting.lockVersion + 1 });
        return structuredClone(meeting);
      }
      // どの会議も文字起こし済み。開くと、画面は完了した工程の結果を読み込む。
      if (cmd === "get_analysis_flow") return { id: "flow", meetingId: args.meetingId, stage: "review", lockVersion: 1, errorMessage: null, diarizationJob: null,
        transcriptionJob: { id: "job", state: "succeeded", outputAnalysisId: window.monFlowOutput } };
      if (cmd === "get_recording_recovery" && window.monRecovered) return structuredClone(window.monRecovered);
      if (cmd === "get_recording_snapshot" && window.monRecording) return structuredClone(window.monRecording);
      if (cmd === "get_meeting_list_diagnostics") window.monDiagnosticReads++;
      if (cmd === "list_meeting_tags") window.monTagReads++;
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

  // 録音中、経過時間と通し番号だけが変わる毎秒の通知では、一覧の行を描き直さない。
  const record = (revision, phase = "recording") => page.evaluate(({ revision, phase }) => {
    const idle = phase === "idle";
    window.monRecording = { revision, phase, elapsedMs: idle ? 0 : revision * 1000, microphoneConnected: !idle, systemAudioConnected: !idle,
      meetingId: idle ? null : "m1", sessionId: idle ? null : "430d3e77-22f6-4b96-96fb-5bf3b4b1fd65", errorMessage: null };
    window.__mon.emitPlain("session-changed", structuredClone(window.monRecording));
  }, { revision, phase });
  const timer = page.locator(".header-timer");
  await record(1);
  await timer.filter({ hasText: "00:00:01" }).waitFor();
  const ticking = await renders(async () => {
    for (let revision = 2; revision <= 6; revision++) { await record(revision); await page.clock.runFor(1000); }
  });
  check(ticking === 0, `five seconds of recording rendered ${ticking} rows`);
  check(await timer.textContent() === "00:00:06", `the header timer shows ${await timer.textContent()}`);
  // 画面を開くときは、その時点の通し番号と照合する。
  await page.getByRole("button", { name: "録音画面へ", exact: true }).click();
  const clock = page.getByLabel("録音経過時間", { exact: true });
  await clock.filter({ hasText: "00:00:06" }).waitFor();
  await record(7);
  await clock.filter({ hasText: "00:00:07" }).waitFor();
  await record(8, "stopping");
  await page.getByRole("region", { name: "録音状態", exact: true }).getByText("録音を停止しています").waitFor();
  await record(9, "idle");
  await page.locator(".sidebar").getByRole("button", { name: "会議一覧", exact: true }).click();
  await last.waitFor();
  results.push("elapsed-time updates render no rows; the header and recording clocks advance");

  // 会議を開いている間は、裏の一覧の行を描き直さない。
  await last.click();
  await page.locator(".topbar h1", { hasText: `会議 ${total}` }).waitFor();
  const hidden = await renders(async () => {
    await page.getByRole("button", { name: "会議名を変更", exact: true }).click();
    await page.getByRole("dialog").getByRole("textbox").fill("描き直しの確認");
    await page.keyboard.press("Escape");
  });
  check(hidden === 0, `the hidden list rendered ${hidden} rows`);
  const listReads = () => page.evaluate(() => [window.monListReads, window.monDiagnosticReads, window.monTagReads]);
  const heading = title => page.locator(".topbar h1", { hasText: title });
  const open = async (title = `会議 ${total}`) => {
    await page.getByRole("button", { name: title, exact: true }).click();
    await heading(title).waitFor();
    await settle();
  };
  const close = async () => {
    await page.getByRole("button", { name: "会議一覧", exact: true }).click();
    await page.locator(".meeting-table").waitFor();
    await settle();
  };
  const emit = async (event, payload) => {
    await page.evaluate(([event, payload]) => window.__mon.emitPlain(event, payload), [event, payload]);
    await settle();
  };
  const unchangedReads = async (label, action) => {
    await page.clock.runFor(1100);
    const start = await listReads();
    await action();
    const end = await listReads();
    check(JSON.stringify(end) === JSON.stringify(start), `${label} reread the list, diagnostics, tags: ${start} -> ${end}`);
  };

  // 会議を開く・閉じるだけでは、一覧も診断もタグも読み直さない。
  await unchangedReads("closing a meeting", close);
  await unchangedReads("opening and closing a transcribed meeting", async () => { await open(); await close(); });
  await unchangedReads("going back from a meeting", async () => {
    await open();
    await page.getByRole("button", { name: "前の画面へ戻る", exact: true }).click();
    await page.locator(".meeting-table").waitFor();
    await settle();
  });
  results.push("opening and closing a meeting reads neither the list, diagnostics nor tags");

  // 会議詳細にいる間に裏で中身が変わったら、戻ったときに1回だけ読み直して最新にする。
  const front = async (id, title) => page.evaluate(([id, title]) => {
    const index = window.monMeetings.findIndex(meeting => meeting.id === id);
    const [meeting] = window.monMeetings.splice(index, 1);
    window.monMeetings.unshift({ ...meeting, title, updatedAt: meeting.updatedAt + 1, lockVersion: meeting.lockVersion + 1 });
  }, [id, title]);
  const importEnded = busy => ({ revision: busy ? 1 : 2, phase: busy ? "copying" : "failed", busy, recordingBlocked: false, token: null, fileName: null,
    info: null, sourceBytes: null, requiredBytes: null, availableBytes: null, completed: 0, saved: null, errorMessage: null });
  const changes = [
    // [操作, 一覧の先頭になる会議, イベント, 内容]
    ["a background publication or speaker completion", "m2", "analysis-version-changed", "m2"],
    ["a publication confirmed on screen", "m3", "analysis-flow-changed", { id: "flow", meetingId: "m3", stage: "review" }],
    ["a finished audio import", "m4", "audio-import-changed", importEnded(false)],
    ["a failed processing job diagnostic", "m5", "analysis-worker-error", "合成の処理エラー"],
  ];
  for (const [label, id, event, payload] of changes) {
    await page.clock.runFor(1100);
    await open();
    const before = await reads(), title = `変更した会議 ${id}`;
    await front(id, title);
    await emit(event, payload);
    check(await reads() === before, `${label}: the hidden list was reread`);
    await close();
    check(await reads() === before + 1, `${label}: returning read the list ${await reads() - before} times`);
    check(await page.locator(".meeting-name").first().innerText() === title, `${label}: the changed meeting is not first`);
    await unchangedReads(`${label}, a second visit`, async () => { await open(); await close(); });
  }
  // 一覧を表示中の変化も、次に会議から戻ったときに反映する。
  await front("m6", "表示中に変わった会議");
  await emit("analysis-version-changed", "m6");
  await page.clock.runFor(1100);
  await open();
  await close();
  await page.getByRole("button", { name: "表示中に変わった会議", exact: true }).waitFor();
  await unchangedReads("progress of an analysis or an import", async () => {
    await open();
    await emit("analysis-flow-changed", { id: "flow", meetingId: "m7", stage: "transcription" });
    await emit("audio-import-changed", importEnded(true));
    await close();
  });
  results.push("background changes are reread exactly once when returning from a meeting");

  // 開いている会議の結果が置き換わったら、その場で一覧も読み直す。
  await page.clock.runFor(1100);
  await open();
  before = await reads();
  await page.evaluate(() => {
    const meeting = window.monMeetings.find(meeting => meeting.id === "m40");
    Object.assign(meeting, { updatedAt: meeting.updatedAt + 1, lockVersion: meeting.lockVersion + 1 });
    window.monFlowOutput = "republished";
  });
  await emit("analysis-flow-changed", { id: "flow", meetingId: "m40", stage: "review" });
  await page.waitForFunction(count => window.monListReads > count, before);
  await close();
  check(await reads() === before + 1, `a republished open meeting read the list ${await reads() - before} times`);

  // 改名・復旧・片付けは、その場で一覧と選んだ会議を読み直す。
  await page.clock.runFor(1100);
  await open();
  before = await reads();
  await page.getByRole("button", { name: "会議名を変更", exact: true }).click();
  await page.getByRole("dialog").getByRole("textbox").fill("改名した会議");
  await page.getByRole("dialog").getByRole("button", { name: "保存", exact: true }).click();
  await heading("改名した会議").waitFor();
  await close();
  check(await reads() === before + 1, `renaming read the list ${await reads() - before} times`);
  await page.getByRole("button", { name: "改名した会議", exact: true }).waitFor();
  for (const [label, event, payload, title] of [["recovery", "recordings-recovered", ["m40"], "復旧した会議"], ["cleanup", "background-cleanup-finished", null, "片付けた会議"]]) {
    await page.clock.runFor(1100);
    await open(label === "recovery" ? "改名した会議" : "復旧した会議");
    before = await reads();
    await front("m40", title);
    await emit(event, payload);
    await heading(title).waitFor();
    check(await reads() === before + 1, `${label} did not reread the list at once`);
    await close();
    check(await reads() === before + 1, `${label}: returning reread the list again`);
    await page.getByRole("button", { name: title, exact: true }).waitFor();
  }
  results.push("publication, rename, recovery and cleanup keep the open meeting and the list current");

  // 保存済みの録音の回復が残っていても、開く・閉じるでは読み直さない。
  await page.evaluate(() => {
    window.monRecovered = { runId: "recovered", revision: 1, phase: "completed", origin: "startup", targetSessionId: null, error: null,
      items: [{ sessionId: "session", meetingId: "m40", meetingTitle: "片付けた会議", phase: "succeeded", startedAtMs: 0, error: null }] };
  });
  before = await reads();
  await emit("recording-recovery-changed", null);
  await page.waitForFunction(count => window.monListReads > count, before);
  await unchangedReads("opening a recovered meeting", async () => { await open("片付けた会議"); await close(); });
  results.push("a saved recovery result is reread once, not on every visit");

  // ほかの画面から戻るときは、これまでどおり読み直す。
  await page.clock.runFor(1100);
  await open("片付けた会議");
  await page.getByRole("button", { name: "ジョブ一覧", exact: true }).click();
  await settle();
  await page.evaluate(() => { window.monMeetings[2].title = "別の画面の間に変わった会議"; });
  await page.clock.runFor(1100);
  before = await reads();
  await close();
  await page.getByRole("button", { name: "別の画面の間に変わった会議", exact: true }).waitFor();
  check(await reads() === before + 1, `returning from another screen read the list ${await reads() - before} times`);
  results.push("returning from another screen still rereads the list");

  // 戻ると、元のスクロール位置になる。
  const target = page.getByRole("button", { name: "会議 30", exact: true });
  await target.scrollIntoViewIfNeeded();
  const kept = await target.evaluate(button => Math.round(button.getBoundingClientRect().top));
  await target.click();
  await heading("会議 30").waitFor();
  await close();
  check(Math.abs(await target.evaluate(button => Math.round(button.getBoundingClientRect().top)) - kept) <= 1, "the scroll position moved");
  results.push("a closed meeting returns to the same scroll position");
  return results;
}
