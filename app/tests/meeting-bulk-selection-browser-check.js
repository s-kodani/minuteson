// Full workspace with synthetic IPC only. No native files, recordings or user data.
async (page, capturePath) => {
  const results = [];
  const check = (ok, message) => { if (!ok) throw Error(message); };
  const origin = "http://127.0.0.1:1420/";
  const shots = !!process.env.MON_BULK_SHOTS;
  const wide = { width: 1280, height: 860 }, narrow = { width: 390, height: 844 };
  const T = { a: "週次定例（プロダクト）", b: "顧客ヒアリング（A社）", c: "新機能の設計レビュー", d: "四半期計画の打ち合わせ", e: "採用面接の振り返り", f: "障害対応の事後検討", g: "営業企画の進め方", h: "経営会議 2026年10月" };
  const shot = async name => { if (shots) { await page.clock.runFor(200); await page.screenshot({ path: capturePath(`${name}.png`) }); } };
  const until = async (test, message) => {
    for (let i = 0; i < 200; i++) { if (await test()) return; await page.clock.runFor(100); }
    throw Error(`timed out: ${message}`);
  };
  const fixture = () => page.evaluate(() => ({ log: window.bulkFixture.log, deleted: window.bulkFixture.deleted.length, audioDeleted: window.bulkFixture.audioDeleted.length }));
  const open = async (query = "", size = wide) => {
    await page.setViewportSize(size);
    await page.goto(`${origin}${query}`);
    await page.waitForFunction(() => !!window.bulkFixtureReady);
    await page.getByRole("heading", { name: "会議一覧", exact: true }).waitFor();
    await page.getByRole("button", { name: `${T.a}の操作`, exact: true }).waitFor();
    // Any appearance of the single-meeting confirmation counts as a regression.
    await page.evaluate(() => {
      window.singleDialogs = 0;
      new MutationObserver(() => { if (document.querySelector('dialog[open] [id="deletion-confirm-title"], dialog[open] [id="audio-deletion-title"]')) window.singleDialogs++; }).observe(document.body, { subtree: true, childList: true, attributes: true });
    });
    await page.clock.runFor(300);
  };
  const behave = values => page.evaluate(v => { for (const [title, mode] of Object.entries(v)) window.bulkFixture.behavior[window.bulkFixture.idOf(title)] = mode; }, values);
  const select = async () => {
    await page.getByRole("button", { name: "選択", exact: true }).click();
    await page.getByText("選べません", { exact: false }).first().waitFor();
  };
  const box = key => page.getByRole("checkbox", { name: `${T[key]}を選択`, exact: true });
  const pick = async (...keys) => { for (const key of keys) await box(key).check(); };
  const dialog = () => page.getByRole("dialog");
  const press = name => dialog().getByRole("button", { name, exact: false }).click();
  const listed = async () => (await page.locator(".meeting-name").allTextContents());

  // React の開発用フックで、描き直した部品を数える（子が前回と同じ部分は描き直していない）。
  await page.addInitScript(() => {
    const counts = window.monRenders = {};
    const walk = fiber => {
      const name = fiber.type?.name;
      if (name && (!fiber.alternate || fiber.flags & 1)) counts[name] = (counts[name] ?? 0) + 1;
      if (!fiber.alternate || fiber.child !== fiber.alternate.child) for (let child = fiber.child; child; child = child.sibling) walk(child);
    };
    window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = { supportsFiber: true, renderers: new Map(), inject: () => 1,
      onCommitFiberRoot: (_id, root) => walk(root.current), onScheduleFiberRoot() {}, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {} };
  });
  const renders = () => page.evaluate(() => {
    const counts = { ...window.monRenders };
    for (const name of Object.keys(window.monRenders)) delete window.monRenders[name];
    return counts;
  });
  // まとめての処理の前後で、会議の一覧と一緒に読むものを数える。
  const resetReads = () => page.evaluate(() => { window.bulkFixture.counts = {}; });
  const expectReads = async (expected, message) => {
    await page.clock.runFor(500);
    const counts = await page.evaluate(() => ["list_meetings", "get_meeting_list_diagnostics", "list_meeting_tags"].map(command => window.bulkFixture.counts[command] ?? 0));
    check(counts.every(count => count === expected), `${message}: list reads ${counts}`);
  };
  const search = () => page.getByRole("searchbox", { name: "会議名を検索" });
  const nav = name => page.getByRole("button", { name, exact: true }).click();

  // 1. The normal list only gains the button; selection mode toggles in and out.
  await open();
  check(await page.getByRole("checkbox").count() === 0, "normal list shows checkboxes");
  await shot("after-list-wide");
  check(await page.getByRole("button", { name: "選択", exact: true }).isVisible(), "selection button missing");
  await select();
  check(await page.getByRole("checkbox", { name: /すべて選択/ }).count() === 1, "select-all missing");
  check(await page.getByRole("button", { name: /の操作$/ }).count() === 0, "row menus remain in selection mode");
  await shot("after-select-empty-wide");
  await page.keyboard.press("Escape");
  check(await page.getByRole("checkbox").count() === 0, "Escape kept selection mode");
  await select();
  await page.getByRole("button", { name: "選択をやめる", exact: true }).click();
  check(await page.getByRole("checkbox").count() === 0, "leaving selection mode kept checkboxes");
  await select(); check(await page.getByRole("checkbox", { checked: true }).count() === 0, "selection survived leaving the mode");
  results.push("selection mode toggles; Escape leaves it");

  // 2. Blocked meetings are disabled with a visible reason; audio-less ones are selectable.
  check(await box("d").isDisabled() && await box("f").isDisabled(), "blocked meetings are selectable");
  check(await page.getByText("録音の保存中のため、完了するまで削除できません。").isVisible(), "blocked reason hidden");
  check(await box("d").getAttribute("aria-describedby") !== null, "blocked checkbox has no description");
  check(await box("e").isEnabled() && await box("g").isEnabled(), "audio-less meetings should be selectable for delete");
  await page.getByRole("checkbox", { name: /すべて選択/ }).check();
  check(!await box("d").isChecked() && !await box("f").isChecked() && await box("a").isChecked() && await box("g").isChecked(), "select-all included blocked meetings or skipped selectable ones");
  check(await page.getByRole("status").filter({ hasText: "6件を選択中" }).isVisible(), "select-all count");
  await shot("after-select-all-wide");
  await page.getByRole("checkbox", { name: /すべて選択/ }).uncheck();
  check(await page.getByRole("checkbox", { checked: true }).count() === 0, "deselect-all left checks");
  results.push("blocked meetings disabled with reasons; select-all skips them");

  // 3. Audio-only is disabled with a reason while a meeting without audio is selected.
  await pick("a", "b", "e");
  const audio = page.getByRole("button", { name: "音声のみ削除", exact: true });
  check(await audio.isDisabled(), "audio-only enabled with an audio-less meeting selected");
  check(await page.getByText("音声のない会議（1件）を選んでいるため、音声のみ削除は使えません。").isVisible(), "audio-only reason hidden");
  check((await audio.getAttribute("aria-describedby")) !== null, "audio-only reason is not described");
  await shot("after-select-some-wide");
  await box("e").uncheck();
  check(await audio.isEnabled(), "audio-only stays disabled without audio-less meetings");
  results.push("audio-only disabled with a reason for audio-less selections");

  // 4. One confirmation lists every name; all selected meetings are deleted through review → start, in order.
  await pick("c");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await dialog().getByRole("heading", { name: "3件の会議を削除" }).waitFor();
  const names = await dialog().getByRole("list", { name: "削除する会議" }).locator("li").allTextContents();
  check(JSON.stringify(names) === JSON.stringify([T.a, T.b, T.c]), `confirmation names ${names}`);
  await shot("after-confirm-delete-wide");
  check((await fixture()).log.length === 0, "native review ran before confirmation");
  await press("キャンセル");
  check((await fixture()).log.length === 0, "cancelling reached native deletion");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await resetReads();
  await press("削除（3件）");
  await until(async () => (await fixture()).deleted === 3, "three meetings deleted");
  await page.getByText("3件の会議を削除しました。この操作は取り消せません。").first().waitFor();
  const log = (await fixture()).log.map(item => item.command + (item.action ? `:${item.action}` : ""));
  check(JSON.stringify(log) === JSON.stringify(Array(3).fill(["review_meeting_deletion", "start_data_operation:publish"]).flat()), `native order ${log}`);
  check(JSON.stringify(await listed()) === JSON.stringify([T.d, T.e, T.f, T.g, T.h]), `list after delete ${await listed()}`);
  check(await page.getByRole("checkbox").count() === 0, "selection mode stayed after full success");
  await expectReads(1, "three deletions");
  check(await page.evaluate(() => window.singleDialogs) === 0, "single-meeting confirmation appeared during the batch");
  await shot("after-done-toast-wide");
  results.push("one confirmation; each meeting reviewed then started in order; toast; no per-meeting dialog");

  // 5. Audio-only for several meetings: no per-meeting dialog, audio marked deleted. A meeting with unregistered
  //    audio is included automatically, exactly like the single-item confirmation (delete_including_unregistered).
  await open();
  await behave({ [T.b]: "unregistered" });
  await select();
  await pick("a", "b", "c");
  await page.getByRole("button", { name: "音声のみ削除", exact: true }).click();
  await dialog().getByRole("heading", { name: "3件の音声だけを削除" }).waitFor();
  await shot("after-confirm-audio-wide");
  await resetReads();
  await press("音声のみ削除（3件）");
  await until(async () => (await fixture()).audioDeleted === 3, "three audio deleted");
  await page.getByText("3件の会議の音声だけを削除しました。").first().waitFor();
  await expectReads(1, "three audio deletions");
  const audioLog = (await fixture()).log.map(item => item.command);
  check(audioLog.filter(c => c === "review_meeting_audio_deletion").length === 3 && !audioLog.includes("review_meeting_deletion"), `audio native calls ${audioLog}`);
  const audioActions = (await fixture()).log.filter(item => item.command === "start_data_operation").map(item => item.action);
  check(JSON.stringify(audioActions) === JSON.stringify(["publish", "delete_including_unregistered", "publish"]), `audio start actions ${audioActions}`);
  check(!audioLog.includes("cancel_data_operation"), "audio-only cancelled a meeting with unregistered audio");
  check(await page.evaluate(() => window.singleDialogs) === 0, "single audio confirmation appeared during the batch");
  // 成功通知は「選択」の上に滑り込む。押している間に重なるとクリックにならないので、先に閉じる。
  await page.getByRole("button", { name: "成功通知を閉じる", exact: true }).click();
  await page.getByRole("button", { name: "成功通知を閉じる", exact: true }).waitFor({ state: "detached" });
  await select();
  check(await page.getByText("音声は削除済みです。音声のみ削除の対象外です。").count() >= 1, "deleted audio not reflected");
  results.push("audio-only batch uses the audio review path and includes unregistered audio like the single-item flow");

  // 6. Failures: the rest continues; failed meetings are listed with reasons and stay selected; nothing unsafe starts.
  await open();
  await behave({ [T.b]: "unregistered", [T.c]: "refuse", [T.h]: "fail" });
  await select();
  await pick("a", "b", "c", "h");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await resetReads();
  await press("削除（4件）");
  await until(async () => await dialog().getByRole("heading", { name: "3件を処理できませんでした" }).count() === 1, "failure report");
  const failures = await dialog().getByRole("list", { name: "処理できなかった会議" }).locator("li").allTextContents();
  check(failures.length === 3 && failures[0].includes(T.b) && failures[0].includes("1件ずつの削除で確かめてください") && failures[1].includes(T.c) && failures[1].includes("確認の直前に対象会議の処理が始まりました") && failures[2].includes(T.h) && failures[2].includes("ほかのアプリが使用中"), `failure list ${failures}`);
  check((await dialog().textContent()).includes("4件中1件の削除が完了しました。"), "failure summary");
  check((await fixture()).log.some(item => item.command === "cancel_data_operation"), "unregistered review was not cancelled");
  check((await fixture()).log.filter(item => item.command === "start_data_operation").length === 2, "unregistered or refused meeting reached start");
  await expectReads(1, "a batch with failures");
  await shot("after-result-failure-wide");
  check(await page.evaluate(() => window.bulkFixture.deleted.length) === 1, "only the clean meeting should be deleted");
  await dialog().getByRole("button", { name: "閉じる", exact: true }).click();
  await until(async () => await box("a").count() === 0, "deleted meeting leaves the list");
  check(await box("b").isChecked() && await box("c").isChecked() && await box("h").isChecked(), "failed meetings are not kept selected");
  await shot("after-result-failure-retry-wide");
  results.push("failures reported with reasons, rest continues, failed stay selected, unregistered files never deleted");

  // 7. Abort: the running meeting finishes, the rest never starts.
  await open();
  await behave({ [T.a]: "slow" });
  await select();
  await pick("a", "b", "c");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await resetReads();
  await press("削除（3件）");
  await dialog().getByRole("button", { name: "残りを中止" }).waitFor();
  await until(async () => await page.evaluate(() => window.bulkFixture.log.some(item => item.command === "start_data_operation") && !!window.bulkFixture.release), "first meeting running");
  await page.getByRole("status").filter({ hasText: "3件中0件" }).waitFor();
  await shot("after-running-wide");
  await dialog().getByRole("button", { name: "残りを中止" }).click();
  await dialog().getByText("いまの会議の処理が終わったら止めます。").waitFor();
  await page.evaluate(() => window.bulkFixture.release());
  await until(async () => await dialog().getByRole("heading", { name: "処理を中止しました" }).count() === 1, "abort report");
  check((await dialog().textContent()).includes("3件中1件の削除が完了しました。残り2件は、中止したため始めていません。"), "abort summary");
  check((await fixture()).log.filter(item => item.command === "review_meeting_deletion").length === 1, "meetings started after abort");
  check((await fixture()).deleted === 1, "the running meeting was not finished");
  await expectReads(1, "a stopped batch");
  await shot("after-result-abort-wide");
  await dialog().getByRole("button", { name: "閉じる", exact: true }).click();
  check(JSON.stringify(await listed()) === JSON.stringify(Object.values(T).slice(1)), `list after a stopped batch ${await listed()}`);
  check(await box("b").isChecked() && await box("c").isChecked(), "unstarted meetings are not kept selected");
  results.push("abort finishes the running meeting and starts nothing else");

  // 7b. 処理の途中は、終わった会議を手元の一覧から除くだけで、読み直さない。
  await open();
  await behave({ [T.b]: "slow" });
  await select();
  await pick("a", "b");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await resetReads();
  await press("削除（2件）");
  await until(async () => await page.evaluate(() => !!window.bulkFixture.release), "second meeting running");
  await until(async () => !(await listed()).includes(T.a), "finished meeting leaves the list during the batch");
  await expectReads(0, "a running batch");
  await page.evaluate(() => window.bulkFixture.release());
  await until(async () => (await fixture()).deleted === 2, "two meetings deleted");
  await expectReads(1, "the end of the batch");
  check(JSON.stringify(await listed()) === JSON.stringify(Object.values(T).slice(2)), `list after the batch ${await listed()}`);
  results.push("finished meetings leave the list locally and the list is read once at the end, also after stops and failures");

  // 7c. 再起動が必要になって止まったときも、最後に1回読み直す。
  await open();
  await behave({ [T.a]: "restart" });
  await select();
  await pick("a", "b");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await resetReads();
  await press("削除（2件）");
  await until(async () => await dialog().getByRole("heading", { name: "処理を途中で止めました" }).count() === 1, "restart report");
  await expectReads(1, "a batch stopped by a required restart");
  check(JSON.stringify(await listed()) === JSON.stringify(Object.values(T).slice(1)), `list after a required restart ${await listed()}`);
  results.push("a batch stopped by a required restart reads the list once");

  // 8. An unfinished record stops the batch: later meetings are not started.
  await open();
  await behave({ [T.a]: "attention" });
  await select();
  await pick("a", "b");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await press("削除（2件）");
  await until(async () => await dialog().getByRole("heading", { name: "1件を処理できませんでした" }).count() === 1, "attention report");
  check((await dialog().textContent()).includes("残り1件は、続けられない状態になったため始めていません。"), "attention did not stop the batch");
  check((await fixture()).log.filter(item => item.command === "review_meeting_deletion").length === 1, "next meeting was reviewed after an unfinished record");
  results.push("an unfinished record stops the rest");

  // 9. A lost acceptance response stops the batch.
  await open();
  await behave({ [T.a]: "unknown" });
  await select();
  await pick("a", "b");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  await press("削除（2件）");
  await until(async () => await dialog().getByRole("heading", { name: "1件を処理できませんでした" }).count() === 1, "unknown report");
  check((await dialog().textContent()).includes("受付結果を確定できません"), "unknown result not reported");
  check((await fixture()).log.filter(item => item.command === "review_meeting_deletion").length === 1, "next meeting was reviewed after an unknown result");
  results.push("an unknown acceptance result stops the rest");

  // 10. A search hides meetings but keeps their selection; the count says so and the confirmation names everyone.
  await open();
  await select();
  await pick("a", "c");
  await page.getByRole("searchbox", { name: "会議名を検索" }).fill("週次");
  await page.getByRole("status").filter({ hasText: "2件を選択中（うち1件は検索で非表示）" }).waitFor();
  await shot("after-select-hidden-by-search-wide");
  await page.getByRole("button", { name: "削除", exact: true }).click();
  const hiddenNames = await dialog().getByRole("list", { name: "削除する会議" }).locator("li").allTextContents();
  check(JSON.stringify(hiddenNames) === JSON.stringify([T.a, T.c]), `hidden selection names ${hiddenNames}`);
  await press("キャンセル");
  await page.getByRole("searchbox", { name: "会議名を検索" }).fill("");
  check(await box("c").isChecked(), "hidden selection was lost");
  await page.getByRole("searchbox", { name: "会議名を検索" }).fill("存在しない会議");
  check(await page.getByRole("button", { name: "選択をやめる", exact: true }).isVisible(), "cannot leave selection mode with no search match");
  await shot("after-select-no-match-wide");
  results.push("hidden selection kept, counted and named");

  // 11. Keyboard: Tab reaches checkboxes and Space toggles them.
  await open();
  await select();
  await box("a").focus();
  await page.keyboard.press("Space");
  check(await box("a").isChecked(), "Space did not select");
  await page.keyboard.press("Tab"); await page.keyboard.press("Tab"); await page.keyboard.press("Space");
  check(await box("b").isChecked(), "Tab/Space did not select the next row");
  await shot("after-keyboard-focus-wide");
  results.push("keyboard selection");

  // 12. When the deletion check fails nothing can be chosen until it is re-read.
  await open("?scenario=availability-fail");
  await page.getByRole("button", { name: "選択", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "読み込めませんでした" }).waitFor();
  check(await box("a").isDisabled(), "meeting selectable while the check failed");
  await shot("after-availability-error-wide");
  results.push("availability failure blocks selection");

  // 13. Typing redraws the list, not the main window, and the text survives another screen.
  await open();
  await renders();
  await search().pressSequentially("週次");
  await until(async () => (await listed()).length === 1, "search filtered");
  const typing = await renders();
  check(!typing.MainWindow && typing.LibraryMeetingList >= 2, `typing redrew MainWindow ${typing.MainWindow ?? 0} times, the list ${typing.LibraryMeetingList ?? 0} times`);
  await nav("ボイス一覧");
  await until(async () => await search().count() === 0, "left the meeting list");
  check((await renders()).MainWindow > 0, "the render counter does not see the main window");
  await nav("会議一覧");
  await until(async () => await search().count() === 1, "returned to the meeting list");
  check(await search().inputValue() === "週次" && (await listed()).length === 1, "search text was lost on another screen");
  results.push("typing in the search box does not redraw the main window; the text survives another screen");

  // 14. Selection mode asks only about meetings without a result; returning asks about all of them again.
  const asked = () => page.evaluate(() => window.bulkFixture.checked.splice(0));
  const expectAsked = async (expected, message) => {
    await page.clock.runFor(300);
    const actual = await asked();
    check(JSON.stringify(actual) === JSON.stringify(expected), `${message}: asked ${JSON.stringify(actual)}`);
  };
  const all = Object.values(T), others = all.filter(title => title !== T.a);
  await open();
  await search().fill("週次");
  await asked();
  await page.getByRole("button", { name: "選択", exact: true }).click();
  await until(async () => await box("a").isEnabled(), "first meeting checked");
  await expectAsked([[T.a]], "starting selection");
  await search().fill("");
  await until(async () => await box("g").isEnabled(), "other meetings checked");
  await expectAsked([others], "widening the search");
  await search().pressSequentially("週次");
  await search().fill("");
  await expectAsked([], "searching among checked meetings");
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expectAsked([all], "returning to the window");
  await page.locator(".meeting-name", { hasText: T.b }).click();
  await until(async () => !await page.locator(".meeting-table-frame").isVisible(), "meeting opened");
  // 会議の画面は、開いた会議だけを自分で確かめる。選択の一覧は、隠れている間は問い合わせない。
  await page.clock.runFor(300);
  const whileOpen = await asked();
  check(whileOpen.every(titles => JSON.stringify(titles) === JSON.stringify([T.b])), `while a meeting is open: asked ${JSON.stringify(whileOpen)}`);
  await nav("会議一覧");
  await until(async () => await box("a").isVisible(), "returned from the meeting");
  await expectAsked([all], "returning from a meeting");
  await page.evaluate(() => window.bulkFixture.addMeeting("追加の会議"));
  await until(async () => (await listed()).includes("追加の会議"), "list re-read");
  await expectAsked([[...all, "追加の会議"]], "after the meeting list changed");
  results.push("only unchecked meetings are asked about; focus, return and list changes check all again");

  // 15. 会議名の変更の入力では、隠れている一覧の行を組み立て直さない。
  await open();
  await page.locator(".meeting-name", { hasText: T.b }).click();
  await page.getByRole("button", { name: "会議名を変更", exact: true }).click();
  const renameInput = page.getByRole("dialog").getByRole("textbox");
  await renameInput.fill("");
  await page.clock.runFor(1000);
  await renders();
  await page.evaluate(() => { window.bulkFixture.rowReads = 0; });
  await renameInput.pressSequentially("新しい名前");
  check((await renders()).MainWindow >= 5, "typing the new title did not redraw the main window");
  check(await page.evaluate(() => window.bulkFixture.rowReads) === 0, `typing a new title rebuilt list rows (${await page.evaluate(() => window.bulkFixture.rowReads)} reads)`);
  results.push("typing a new meeting title does not rebuild the hidden list rows");

  // 16. 会議が多くても、選択の描き直しで会議の数の2乗の探索をしない。通知の部品は、診断のある会議の分だけ。
  await open();
  await renders();
  await page.evaluate(() => window.bulkFixture.addMeetings(200));
  await until(async () => (await listed()).length === 208, "many meetings listed");
  const notices = (await renders()).ToastNotice ?? 0;
  check(notices < 200, `meetings without diagnostics made notices (${notices})`);
  await page.getByRole("button", { name: "選択", exact: true }).click();
  await until(async () => await box("a").isEnabled(), "many meetings checked");
  await page.evaluate(() => {
    const find = Array.prototype.find;
    window.monFindSteps = 0;
    Array.prototype.find = function (test, self) { return find.call(this, (...args) => { window.monFindSteps++; return test.apply(self, args); }); };
    window.monRestoreFind = () => { Array.prototype.find = find; };
  });
  await box("a").check();
  await page.getByRole("status").filter({ hasText: "1件を選択中" }).waitFor();
  const steps = await page.evaluate(() => { window.monRestoreFind(); return window.monFindSteps; });
  check(steps < 208 * 10, `one selection searched ${steps} meetings`);
  results.push("selection looks meetings up by ID and only diagnosed meetings have notices");

  // 17. 診断の通知は、消した後に診断がなくなって再び起きたら、もう一度履歴に出る。
  await open();
  const integrity = page.locator(".notification-rows").getByText(`会議「${T.a}」：音声なし。`, { exact: false });
  const diagnose = async on => {
    await page.evaluate(([title, on]) => {
      const f = window.bulkFixture;
      f.diagnostics = on ? [{ meetingId: f.idOf(title), reason: "audio_missing", message: "合成診断" }] : [];
      return f.reread();
    }, [T.a, on]);
    await page.clock.runFor(300);
    // 読み直しの結果が一覧に出るまで待つ。待たずに次へ進むと、診断がなくなった状態が一度も反映されないことがある。
    await page.locator(".meeting-table tbody tr").filter({ hasText: T.a }).getByText(on ? "音声なし" : "録音済み", { exact: true }).waitFor();
  };
  await page.getByRole("button", { name: "通知一覧", exact: true }).click();
  await diagnose(true);
  await integrity.waitFor();
  await page.getByRole("button", { name: "注意通知を削除", exact: true }).click();
  await integrity.waitFor({ state: "detached" });
  await diagnose(true);
  check(await integrity.count() === 0, "a removed notice returned while its diagnostic was unchanged");
  await diagnose(false); await diagnose(true);
  await integrity.waitFor();
  results.push("a diagnostic that disappears and returns is announced again after its notice was removed");

  // 狭い幅の選択モードでも列の並びは通常と同じで、収まらない分は表の枠の中で横にスクロールする。
  await open("", { width: 400, height: 844 }); await select(); await pick("a");
  const geometry = async () => page.evaluate(() => {
    const frame = document.querySelector(".meeting-table-frame"), table = frame.querySelector("table");
    const head = [...table.querySelectorAll("thead th")].map(th => ({ text: th.textContent.trim(), shown: getComputedStyle(th).display !== "none" }));
    return { head, frameWidth: frame.clientWidth, scrollWidth: frame.scrollWidth, tableWidth: table.getBoundingClientRect().width, pageOverflow: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1 };
  });
  const narrowSelecting = await geometry();
  check(narrowSelecting.head.every(item => item.shown) && narrowSelecting.head.map(item => item.text).join("|").startsWith("すべて選択") && narrowSelecting.head.slice(1).map(item => item.text).join("|") === "時間|作成日時|状態", `narrow selection hides or reorders columns: ${JSON.stringify(narrowSelecting)}`);
  check(narrowSelecting.tableWidth >= 764 && narrowSelecting.scrollWidth > narrowSelecting.frameWidth && !narrowSelecting.pageOverflow, `narrow selection must scroll inside the table frame: ${JSON.stringify(narrowSelecting)}`);
  check(await page.locator(".bulk-inline-state").count() === 0, "narrow selection stacked the state under the name");
  await page.locator(".meeting-table-frame").evaluate(frame => { frame.scrollLeft = frame.scrollWidth; });
  const lastState = page.locator(".meeting-table tbody tr").first().locator(".state-pill");
  check(await lastState.evaluate(el => { const r = el.getBoundingClientRect(), f = el.closest(".meeting-table-frame").getBoundingClientRect(); return r.left >= f.left && r.right <= f.right + 1; }), "state is not reachable by scrolling the frame");
  results.push("narrow selection keeps the normal columns and scrolls inside the table frame");

  // Screenshots at a narrow width for the same screens.
  if (shots) {
    await open("", narrow); await shot("after-list-narrow");
    await select(); await shot("after-select-empty-narrow");
    await pick("a", "b", "e"); await shot("after-select-some-narrow");
    await box("e").uncheck(); await page.getByRole("button", { name: "削除", exact: true }).click(); await shot("after-confirm-delete-narrow"); await press("キャンセル");
    await open("", narrow); await behave({ [T.b]: "unregistered", [T.h]: "fail" }); await select(); await pick("a", "b", "h");
    await page.getByRole("button", { name: "削除", exact: true }).click(); await press("削除（3件）");
    await until(async () => await dialog().getByRole("heading", { name: /処理できませんでした/ }).count() === 1, "narrow failure");
    await shot("after-result-failure-narrow");
  }
  return results;
}
