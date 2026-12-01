// Run through playwright-cli run-code. All long work is synthetic IPC.
async (page, capturePath, { approveModelLicense }) => {
  const check = (value, message) => { if (!value) throw Error(message); };
  const common = () => page.getByRole("region", { name: "進行中の処理", exact: true });
  const expand = async () => {
    const button = common().locator('.progress-disclosure');
    await button.waitFor();
    if (await button.getAttribute('aria-expanded') !== 'true') await button.click();
  };
  const results = [];
  await page.clock.setFixedTime(new Date("2026-10-17T00:00:00Z"));
  await page.goto("http://127.0.0.1:1420/tests/operation-progress-browser.html");
  await page.waitForFunction(() => !!window.operationProgressFixture);
  await page.evaluate(() => window.operationProgressFixture.automaticCleanup(true));
  await expand(); await common().getByText("重複モデルを整理中", { exact: true }).waitFor();
  await page.getByRole("button", { name: "設定", exact: true }).click();
  const models = page.getByRole("region", { name: "AIモデル", exact: true });
  await models.waitFor();
  check(await page.locator(".job-nav-count").innerText() === "1", "lazy Settings duplicated automatic model cleanup");
  await page.evaluate(() => window.operationProgressFixture.automaticCleanup(false));
  await common().waitFor({ state: "hidden" });
  results.push("automatic cleanup is visible before first Settings visit and keeps one row when Settings loads");
  await models.getByRole("combobox", { name: "文字起こしのモデル", exact: true }).selectOption("official:synthetic-catalog");
  await page.evaluate(() => { window.modelDownloadFixture.mode = "delay"; });
  await models.getByRole("button", { name: "ダウンロードして使用", exact: true }).first().click();
  await approveModelLicense();
  await page.waitForFunction(() => window.modelDownloadFixture.operations.size === 1);
  await page.clock.setFixedTime(new Date("2026-10-17T00:05:20Z"));
  await page.evaluate(() => window.operationProgressFixture.emitTransfer(58));
  await expand(); await common().getByText(/全体の経過時間 5分20秒/).waitFor();
  await expand(); await common().getByText("50%", { exact: true }).waitFor();
  check(await models.getByRole("progressbar").count() === 0, "model settings duplicates header progress");
  const appearance = await common().evaluate(element => { const style = getComputedStyle(element); return { position: style.position, background: style.backgroundColor, border: style.borderTopWidth, radius: style.borderRadius, shadow: style.boxShadow, top: element.getBoundingClientRect().top, headerBottom: document.querySelector(".topbar").getBoundingClientRect().bottom, insideHeader: !!element.closest(".topbar") }; });
  check(appearance.background !== "rgba(0, 0, 0, 0)" && appearance.border === "1px" && appearance.radius === "12px" && appearance.shadow !== "none", "floating card lacks rounded background or shadow");
  check(!appearance.insideHeader && appearance.top >= appearance.headerBottom + 10, "progress card is not separated below header");
  check(appearance.position === "absolute", "progress occupies a workspace row");
  check(await common().locator("small").isVisible(), "progress detail is hidden");
  await page.evaluate(async () => {
    await window.operationProgressFixture.emitTransfer(100, { operationId: crypto.randomUUID() });
    await window.operationProgressFixture.emitTransfer(20);
  });
  check(await common().getByText("50%", { exact: true }).count() === 1, "foreign or older progress replaced active download");
  await page.getByRole("button", { name: "会議一覧", exact: true }).last().click();
  await expand(); await common().getByText("50%", { exact: true }).waitFor();
  check(await models.count() === 0, "model panel visible after navigation");
  check(await page.evaluate(() => window.modelDownloadFixture.calls.filter(call => call.command === "cancel_model_inspection").length) === 0, "navigation cancelled background model preparation");
  await page.evaluate(async () => {
    const fixture = window.operationProgressFixture;
    await fixture.setRecordingPhase("preparing");
    await fixture.emitModelPause(true, { recipeHash: "f".repeat(64) });
    await fixture.setRecordingPhase("recording");
  });
  check(await common().getByText("録音・保存のため一時停止中", { exact: true }).count() === 0, "foreign pause changed model progress");
  await page.evaluate(() => window.operationProgressFixture.emitModelPause(true));
  await expand(); await common().getByText("録音・保存のため一時停止中", { exact: true }).waitFor();
  await page.evaluate(async () => {
    const fixture = window.operationProgressFixture;
    await fixture.setRecordingPhase("stopping");
    await fixture.setRecordingPhase("saving");
  });
  await common().getByText("録音・保存のため一時停止中", { exact: true }).waitFor();
  check(!await page.evaluate(() => window.modelDownloadFixture.calls.some(call => ["cancel_model_inspection", "place_downloaded_model"].includes(call.command))), "recording or saving cancelled or advanced the download");
  await page.evaluate(async () => {
    const fixture = window.operationProgressFixture;
    await fixture.setRecordingPhase("idle");
    await fixture.emitModelPause(false);
  });
  await expand(); await common().getByText("50%", { exact: true }).waitFor();
  await page.evaluate(() => window.operationProgressFixture.emitTransfer(116));
  await expand(); await common().getByText("取得済み · 展開・検証中", { exact: true }).waitFor();
  check(await common().getByRole("progressbar").getAttribute("value") === null, "100% bytes claimed successful model preparation");
  await page.evaluate(() => window.modelDownloadFixture.finish());
  await expand(); await common().getByText("モデルを配置中", { exact: true }).waitFor();
  await expand(); await common().getByText(/全体の経過時間 5分20秒/).waitFor();
  await page.getByRole("button", { name: "設定", exact: true }).click();
  await expand(); await common().getByText("モデルを配置中", { exact: true }).waitFor();
  await expand(); await common().getByText(/全体の経過時間 5分20秒/).waitFor();
  await page.evaluate(() => {
    window.operationProgressFixture.holdCleanup = true;
    window.modelDownloadFixture.mode = "success";
    window.modelDownloadFixture.finish();
  });
  await expand();
  await common().getByText("重複モデルを整理中", { exact: true }).waitFor();
  await common().getByText("完了後に録音・音声取り込みを開始できます", { exact: false }).waitFor();
  await common().locator(".progress-disclosure").click();
  await common().getByText("重複モデルを整理中", { exact: true }).waitFor({ state: "hidden" });
  check(await common().locator(".progress-ring").isVisible(), "collapsed cleanup changed the common ring");
  await page.getByRole("button", { name: "ジョブ一覧", exact: true }).click();
  const activeJobs = page.locator(".job-list-rows");
  await activeJobs.getByText("重複モデルを整理中", { exact: true }).waitFor();
  check(await activeJobs.locator("li").count() === 1, "cleanup created a second job for the same settings operation");
  await page.evaluate(() => window.operationProgressFixture.finishCleanup());
  await common().waitFor({ state: "hidden" });
  await page.getByRole("tab", { name: "履歴", exact: true }).click();
  const history = page.getByRole("region", { name: "過去のジョブ履歴" });
  await history.getByRole("listitem").getByText("要確認", { exact: true }).waitFor();
  await history.getByRole("button", { name: /モデル準備.*詳細/ }).click();
  await page.getByRole("dialog", { name: "ジョブの詳細" }).getByText("モデル設定は反映済み。重複モデルの整理は未完了", { exact: true }).waitFor();
  await page.getByRole("button", { name: "モデル設定を開く", exact: true }).click();
  await models.getByText("使用中", { exact: true }).waitFor();
  check(await page.evaluate(() => window.modelDownloadFixture.calls.filter(call => call.command === "start_model_download").length) === 1, "returning to settings restarted download");
  check(await page.evaluate(() => {
    const stages = window.modelDownloadFixture.calls.filter(call => ["start_model_download", "place_downloaded_model", "check_model_compatibility", "preview_model_profile_application", "apply_model_profile_application"].includes(call.command));
    return stages.length >= 4 && stages.every(call => typeof call.args.historyOperationId === "string" && call.args.historyOperationId === stages[0].args.historyOperationId);
  }), "one model preparation was split into separate history operations");
  results.push("download percentages, event binding, navigation continuity, recording/save pause, verification and apply");

  await page.goto("http://127.0.0.1:1420/tests/operation-progress-browser.html");
  await page.getByRole("button", { name: "設定", exact: true }).click();
  await models.getByRole("combobox", { name: "文字起こしのモデル", exact: true }).selectOption("official:synthetic-catalog");
  await page.evaluate(() => { window.modelDownloadFixture.mode = "delay"; });
  await models.getByRole("button", { name: "ダウンロードして使用", exact: true }).first().click();
  await approveModelLicense();
  await page.waitForFunction(() => window.modelDownloadFixture.active.size === 1);
  await page.evaluate(() => window.dataFixture.changed({ token: crypto.randomUUID(), kind: "backup", phase: "copying", busy: true }));
  await page.waitForFunction(() => window.modelDownloadFixture.calls.some(call => call.command === "cancel_model_inspection"));
  await page.evaluate(() => window.modelDownloadFixture.finish());
  await expand(); await common().getByText("モデル準備 · 再試行を準備中", { exact: true }).waitFor();
  check(await page.evaluate(() => window.modelDownloadFixture.calls.filter(call => call.command === "place_downloaded_model").length) === 0, "stopped download proceeded to placement");
  results.push("maintenance still stops preparation and cannot auto-advance it");

  await page.goto("http://127.0.0.1:1420/tests/import-browser.html");
  await page.getByRole("button", { name: "音声を取り込む", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "音声を取り込む", exact: true });
  await dialog.getByRole("button", { name: "取り込む", exact: true }).waitFor();
  await page.waitForFunction(() => window.monImportFixture.import.phase === "ready");
  await page.evaluate(() => window.monImportFixture.changed({ phase: "copying", busy: true, completed: 128022 }));
  await dialog.getByText("50%", { exact: true }).waitFor();
  await page.locator('.common-operation-progress progress[value="50"]').waitFor();
  await page.evaluate(() => window.monImportFixture.changed({ phase: "converting", completed: 16000 }));
  await dialog.getByText("25%", { exact: true }).waitFor();
  await page.evaluate(() => window.monImportFixture.changed({ phase: "decoding", completed: 0 }));
  const decoding = dialog.getByRole("progressbar", { name: "会議.wav 音声を復号中", exact: true });
  await decoding.waitFor();
  check(await decoding.getAttribute("value") === null, "decode used a fake percentage");
  const sharedImportProgress = async (label, percent = null) => {
    await dialog.getByText(label, { exact: true }).waitFor();
    await page.waitForFunction(({ label, percent }) => {
      const modal = document.querySelector('dialog[open] progress');
      const common = document.querySelector('.common-operation-progress progress');
      const text = percent === null ? label : `${percent}% · ${label}`;
      return modal?.getAttribute('aria-valuetext') === text && common?.getAttribute('aria-valuetext') === text
        && modal.getAttribute('value') === (percent === null ? null : String(percent))
        && common.getAttribute('value') === (percent === null ? null : String(percent));
    }, { label, percent });
    for (const name of ["取り込む", "音声を選び直す", "閉じる", "確認をキャンセル"])
      check(await dialog.getByRole("button", { name, exact: true }).isDisabled(), `${label}: import control enabled before save completion: ${name}`);
    check(await dialog.getByRole("textbox", { name: "会議名", exact: true }).isDisabled(), `${label}: editable during save`);
  };
  await page.evaluate(() => window.monImportFixture.changed({ phase: "saving", progress: { stage: "import_checking_audio", completed: 0, total: null, unit: "files" } }));
  await sharedImportProgress("取り込み音声を検証中");
  for (const [completed, percent] of [[0, 0], [32000, 50], [64000, 100]]) {
    await page.evaluate(completed => window.monImportFixture.changed({ progress: { stage: "import_creating_wav", completed, total: 64000, unit: "frames" } }), completed);
    await sharedImportProgress("保存用WAVを作成中", percent);
    check(await page.evaluate(() => window.monImportFixture.import.busy && !window.monImportFixture.import.saved), "WAV progress established success before final validation and cleanup");
  }
  await page.evaluate(() => window.monImportFixture.changed({ progress: { stage: "import_creating_wav", completed: 0, total: null, unit: "frames" } }));
  await sharedImportProgress("保存用WAVを作成中");
  for (const [stage, label] of [["import_verifying_audio", "保存内容を検証中"], ["import_committing_audio", "保存結果を登録中"], ["import_cleaning_intermediates", "中間ファイルを整理中"]]) {
    await page.evaluate(stage => window.monImportFixture.changed({ progress: { stage, completed: 0, total: null, unit: "files" } }), stage);
    await sharedImportProgress(label);
  }
  results.push("import modal/common share all saving stages and measured WAV 0/50/100 percent; unknown totals stay indeterminate and validation/registration/cleanup retain operation locks");
  await page.evaluate(() => window.monImportFixture.changed({ phase: "cancelling" }));
  await dialog.getByText("安全に取消中", { exact: true }).waitFor();
  await page.evaluate(() => window.monImportFixture.changed({ phase: "cancelled", busy: false }));
  await page.locator(".common-operation-progress").waitFor({ state: "hidden" });
  results.push("import modal/common share bytes and frames; decode and cancellation are indeterminate");

  await page.route("**/progress-analysis.html", route => route.fulfill({ contentType: "text/html", body: '<html lang="ja"><div id="root"></div><script type="module" src="/tests/browser-fixture.js"></script></html>' }));
  await page.goto("http://127.0.0.1:1420/progress-analysis.html");
  await page.getByRole("button", { name: "会議A", exact: true }).waitFor();
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    const job = { id: crypto.randomUUID(), meetingId: "meeting-0", meetingTitle: "会議A", operationId: crypto.randomUUID(), kind: "transcription", state: "running", completedUnits: 1, totalUnits: 4, errorCode: null, outputAnalysisId: null, pauseReason: null, specHash: "a".repeat(64), inputHash: "b".repeat(64), retryOfJobId: null, attempt: 1, createdAt: Date.now() - 320000, updatedAt: Date.now() };
    f.jobs = [job]; f.notificationJobs = [job];
    f.analysisFlow = { id: crypto.randomUUID(), meetingId: "meeting-0", stage: "transcription", lockVersion: 1, transcriptionJob: job, diarizationJob: null, errorMessage: null };
    await f.emitNotification();
  });
  await expand(); await common().getByText("25%", { exact: true }).waitFor();
  await expand(); await common().getByText(/全体の経過時間 5分20秒/).waitFor();
  await page.getByRole("button", { name: "会議A", exact: true }).click();
  check(await page.locator(".meeting-detail-content .operation-progress").count() === 0, "meeting duplicates header progress");
  for (const state of ["paused", "interrupted", "running"]) {
    await page.evaluate(async state => {
      const f = window.monBrowserFixture, job = { ...f.jobs[0], state, completedUnits: 2, updatedAt: f.jobs[0].updatedAt + 1 };
      f.jobs = [job]; f.notificationJobs = [job]; f.analysisFlow.transcriptionJob = job; await f.emitNotification();
    }, state);
    await expand(); await common().getByText("50%", { exact: true }).waitFor();
  }
  await page.getByRole("button", { name: "設定", exact: true }).click();
  await expand(); await common().getByText("50%", { exact: true }).waitFor();
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    f.notificationJobs = [{ ...f.jobs[0], completedUnits: 4, updatedAt: f.jobs[0].updatedAt + 1 }]; await f.emitNotification();
  });
  await expand(); await common().getByText("文字起こし · 結果を保存中", { exact: true }).waitFor();
  check(await common().getByRole("progressbar").getAttribute("value") === null, "final transcription save claimed success");
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    const first = { ...f.notificationJobs[0], state: "cancelled", updatedAt: f.notificationJobs[0].updatedAt + 1 };
    const next = { ...first, id: crypto.randomUUID(), operationId: crypto.randomUUID(), kind: "diarization", state: "running", completedUnits: 0, totalUnits: 2, createdAt: first.updatedAt + 1, updatedAt: first.updatedAt + 1 };
    f.notificationJobs = [next, first]; await f.emitNotification();
  });
  await expand(); await common().getByText("話者分離 · 処理中", { exact: true }).waitFor();
  check(await common().getByRole("progressbar").getAttribute("value") === null, "diarization without runtime progress invented a percentage");
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    f.notificationJobs = f.notificationJobs.map(job => ({ ...job, state: "failed", errorCode: "synthetic failure", updatedAt: job.updatedAt + 1 })); await f.emitNotification();
  });
  await common().waitFor({ state: "hidden" });
  results.push("transcription header units, no inline duplicate, pause/resume, navigation, finalization, diarization and terminal cleanup");

  for (const [state, phase, done, total, label] of [
    ["running", "whisper_reading", 32000, 64000, "音声を読み込み中"],
    ["running", "whisper_preprocessing", 0, 0, "音声を前処理中"],
    ["running", "whisper_decoding", 80, 100, "認識中"],
    ["paused", null, 0, 0, "一時停止"],
    ["running", "whisper_saving", 0, 0, "結果を保存中"],
  ]) {
    await page.evaluate(async ({ state, phase, done, total }) => {
      const f = window.monBrowserFixture;
      const previous = f.wholeWhisperJob;
      const time = Math.max(Date.now(), (previous?.updatedAt ?? 0) + 1);
      const job = { ...previous, id: previous?.id ?? crypto.randomUUID(), operationId: previous?.operationId ?? crypto.randomUUID(), kind: "transcription", meetingId: "meeting-0",
        meetingTitle: "会議A", createdAt: previous?.createdAt ?? time, updatedAt: time, state, completedUnits: 0, totalUnits: null,
        errorCode: null, outputAnalysisId: null, pauseReason: state === "paused" ? "recording" : null,
        specHash: "a".repeat(64), inputHash: "b".repeat(64), attempt: 1, retryOfJobId: null, whisperWholeInput: true,
        executionProgress: phase ? { phase, completed: 0, total: 1, phaseCompleted: done, phaseTotal: total } : null };
      f.wholeWhisperJob = job; f.jobs = [job]; f.notificationJobs = [job]; await f.emitNotification();
    }, { state, phase, done, total });
    await expand();
    await common().getByText(`文字起こし · ${label}`, { exact: true }).waitFor();
    if (state === "paused") await common().getByText(/^再開すると最初から文字起こしします。/).waitFor();
    if (total > 0) await common().getByText(`${done * 100 / total}%`, { exact: true }).waitFor();
    else check(await common().getByRole("progressbar").getAttribute("value") === null, "unmeasured Whisper phase displayed a percentage");
  }
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    f.notificationJobs = [{ ...f.wholeWhisperJob, state: "cancelled", updatedAt: f.wholeWhisperJob.updatedAt + 1 }];
    await f.emitNotification();
  });
  await common().waitFor({ state: "hidden" });
  results.push("whole Whisper measured phases, restart notice and indeterminate saving");

  await page.evaluate(async () => {
    const f = window.monBrowserFixture, now = Date.now();
    const job = { ...f.notificationJobs[0], id: crypto.randomUUID(), operationId: crypto.randomUUID(), kind: "minutes_generation", state: "queued", completedUnits: 0, totalUnits: 10, errorCode: null, createdAt: now - 600000, updatedAt: now };
    f.notificationJobs = [job]; await f.emitNotification();
  });
  const minutesPercent = async percent => {
    await expand(); await common().getByText(`${percent}%`, { exact: true }).waitFor();
    check(await common().getByRole("progressbar").getAttribute("value") === String(percent), `minutes progress bar did not show ${percent}%`);
  };
  await expand(); await common().getByText("議事録生成 · 待機中 0 / 10", { exact: true }).waitFor();
  await minutesPercent(1);
  for (const [state, done, label, percent] of [
    ["running", 0, "解析中", 1],
    ["running", 2, "解析中", 21],
    ["paused", 2, "一時停止", 21],
    ["running", 7, "解析中", 70],
    ["running", 10, "結果を保存中", 99],
  ]) {
    await page.evaluate(async ({ state, done }) => {
      const f = window.monBrowserFixture;
      f.notificationJobs = [{ ...f.notificationJobs[0], state, completedUnits: done, updatedAt: f.notificationJobs[0].updatedAt + 1 }];
      await f.emitNotification();
    }, { state, done });
    await expand(); await common().getByText(`議事録生成 · ${label} ${done} / 10`, { exact: true }).waitFor();
    await minutesPercent(percent);
    await expand(); await common().getByText(/全体の経過時間 10分0秒/).waitFor();
    if (state === "paused") check(await common().getByText(/工程目：/).count() === 0, "paused job retained a running phase");
    if (state === "running" && done === 2) {
      await page.evaluate(async () => {
        const f=window.monBrowserFixture, job=f.notificationJobs[0];
        const event={jobId:job.id,specHash:job.specHash,attempt:job.attempt,unitIndex:2,invocation:crypto.randomUUID(),invocationOrder:1,startedAtUtcMs:job.updatedAt,sequence:1,phase:"input",merge:false,elapsedMs:320000};
        f.runtimeEvent=event; await f.emitMinutesRuntime(event);
      });
      await expand(); await common().getByText(/3工程目：入力を解析中 · 全体の経過時間 10分0秒/).waitFor();
      await minutesPercent(25);
      await common().screenshot({path:"output/playwright/minutes-performance-input.png"});
      await page.evaluate(async () => { const f=window.monBrowserFixture; await f.emitMinutesRuntime({...f.runtimeEvent,sequence:2,phase:"generating",elapsedMs:321000}); });
      await expand(); await common().getByText(/3工程目：本文を生成中/).waitFor();
      await page.evaluate(async () => { const f=window.monBrowserFixture; await f.emitMinutesRuntime({...f.runtimeEvent,sequence:1,elapsedMs:1}); await f.emitMinutesRuntime({...f.runtimeEvent,jobId:"other-job",sequence:99}); });
      check(await common().getByText(/3工程目：本文を生成中/).count()===1,"stale or foreign runtime event replaced current phase");
      await minutesPercent(27);
    }
    if (state === "running" && done === 7) {
      await page.evaluate(async () => {
        const f = window.monBrowserFixture;
        await f.emitMinutesRuntime({ ...f.runtimeEvent, unitIndex: 7, invocation: crypto.randomUUID(), invocationOrder: 2, startedAtUtcMs: f.notificationJobs[0].updatedAt, sequence: 1, phase: "input", elapsedMs: 0 });
      });
      await expand(); await common().getByText(/8工程目：入力を解析中 · 全体の経過時間 10分0秒/).waitFor();
      await minutesPercent(74);
    }
  }
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    f.notificationJobs = [{ ...f.notificationJobs[0], state: "cancelled", updatedAt: f.notificationJobs[0].updatedAt + 1 }];
    await f.emitNotification();
  });
  await common().waitFor({ state: "hidden" });
  results.push("minutes progress after admission: 1% queued and running, 21% after two saved units, 25% and 27% by phase, 21% paused, 70% and 74% resumed, 99% final saving and terminal cleanup");

  await page.evaluate(async () => {
    const f = window.monBrowserFixture, now = Date.now();
    const base = { ...f.notificationJobs[0], id: crypto.randomUUID(), operationId: crypto.randomUUID(), kind: "transcription", meetingId: "meeting-0", meetingTitle: "会議A", state: "running", completedUnits: 1, totalUnits: 4, errorCode: null, createdAt: now, updatedAt: now };
    f.notificationJobs = [base,
      { ...base, id: crypto.randomUUID(), operationId: crypto.randomUUID(), kind: "diarization", state: "queued", completedUnits: 0 },
      { ...base, id: crypto.randomUUID(), operationId: crypto.randomUUID(), kind: "minutes_generation", state: "queued", completedUnits: 0, totalUnits: 1 },
      { ...base, id: crypto.randomUUID(), operationId: crypto.randomUUID(), meetingId: "meeting-1", meetingTitle: "会議B", state: "paused" }];
    await f.emitNotification();
  });
  await page.waitForFunction(() => document.querySelector(".job-nav-count")?.textContent === "4");
  await expand();
  check(await common().getByRole("button", {name: /ジョブ一覧で確認/}).isVisible(), "expanded progress lost the job-list link");
  await page.getByRole("button", { name: "ジョブ一覧", exact: true }).click();
  const jobs = page.getByRole("region", { name: "バックグラウンドのジョブ一覧", exact: true });
  const summary = jobs.getByRole("status").filter({ hasText: "合計" });
  const activeTab = jobs.getByRole("tab", { name: "進行中 4", exact: true });
  await activeTab.locator(".job-tab-count").getByText("4", { exact: true }).waitFor();
  for (const label of ["合計 4件", "処理中 1件", "待機中 2件"]) await summary.getByText(label, { exact: true }).waitFor();
  await jobs.locator("li").last().waitFor();
  check(await jobs.locator("li").count() === 4, "job inventory hides waiting or paused work");
  check(await jobs.getByText("待機中", { exact: true }).count() === 2, "waiting states are missing");
  await jobs.getByText("議事録生成", { exact: true }).waitFor();
  check(await jobs.locator(".operation-progress-queued progress").first().evaluate(element => getComputedStyle(element).animationName) === "none", "queued work looks like running work");
  await jobs.getByText("一時停止", { exact: true }).waitFor();
  const chipColors = await jobs.evaluate(element => {
    const root = document.documentElement;
    const previousTheme = root.dataset.theme;
    const color = selector => getComputedStyle(element.querySelector(selector)).backgroundColor;
    try {
      return ["light", "dark"].map(theme => {
        root.dataset.theme = theme;
        return {
          summary: [...element.querySelectorAll(".job-list-count .job-chip")].map(chip => getComputedStyle(chip).backgroundColor),
          totalText: getComputedStyle(element.querySelector(".job-chip-total")).color,
          queuedOutline: getComputedStyle(element.querySelector(".job-chip-queued")).outlineWidth,
          running: color(".job-status.job-chip-running"),
          queued: color(".job-status.job-chip-queued"),
          paused: color(".job-status.job-chip-paused"),
        };
      });
    } finally {
      if (previousTheme === undefined) delete root.dataset.theme;
      else root.dataset.theme = previousTheme;
    }
  });
  for (const { summary: colors, totalText, queuedOutline, running, queued, paused } of chipColors) {
    check(new Set([...colors, paused]).size === 4 && colors[1] === running && colors[2] === queued, "job colors do not distinguish counts and states consistently");
    check(colors[0] === "rgb(39, 39, 42)" && totalText === "rgb(255, 255, 255)", "job total is not white text on charcoal");
    check(queuedOutline === "1px", "queued job chip lacks its outline");
  }
  check(chipColors[0].running === "rgb(228, 228, 231)" && chipColors[1].running === "rgb(63, 63, 70)", "running job colors do not follow the neutral palette");
  check(chipColors[0].queued !== chipColors[1].queued, "queued job color does not follow the theme");
  await activeTab.press("ArrowRight");
  const historyTab = jobs.getByRole("tab", { name: "履歴", exact: true, selected: true });
  check(await historyTab.evaluate(element => element === document.activeElement), "history tab did not receive keyboard focus");
  await historyTab.press("Home");
  check(await activeTab.getAttribute("aria-selected") === "true" && await activeTab.evaluate(element => element === document.activeElement), "active tab did not restore keyboard focus");
  await jobs.locator("li").first().getByRole("button", { name: "会議を開く", exact: true }).click();
  await page.getByRole("heading", { name: "会議A", exact: true }).waitFor();
  check(await page.locator(".meeting-detail-content .operation-progress").count() === 0, "opening a job restores inline progress");
  await page.getByRole("button", { name: "ジョブ一覧", exact: true }).click();
  await page.evaluate(async () => { window.monBrowserFixture.notificationReadFail = true; await window.monBrowserFixture.emitNotification(); });
  await page.getByRole("status").filter({hasText:"ジョブの状態を確認中"}).waitFor();
  check(await jobs.locator("li").count() === 4, "failed read cleared retained work");
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    f.notificationReadFail = false;
    f.notificationJobs = f.notificationJobs.map(job => ({ ...job, state: job.state === "running" ? "pausing" : "cancelled", updatedAt: job.updatedAt + 1 }));
    await f.emitNotification();
  });
  for (const label of ["合計 1件", "処理中 1件", "待機中 0件"]) await summary.getByText(label, { exact: true }).waitFor();
  await jobs.locator(".job-status").getByText("停止処理中", { exact: true }).waitFor();
  await page.evaluate(async () => {
    const f = window.monBrowserFixture;
    f.notificationJobs = f.notificationJobs.map(job => ({ ...job, state: "cancelled", updatedAt: job.updatedAt + 1 }));
    await f.emitNotification();
  });
  await jobs.getByRole("heading", { name: "進行中のジョブはありません", exact: true }).waitFor();
  check(await jobs.locator(".job-tab-count").count() === 0 && await summary.count() === 0, "empty job inventory kept the count badges");
  await common().waitFor({ state: "hidden" });
  results.push("job inventory across meetings, waiting minutes generation, paused work, safe navigation, read errors and empty state");
  return { passed: results.length, results };
}
