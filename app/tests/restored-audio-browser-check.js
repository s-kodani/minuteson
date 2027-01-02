// 音声の削除の再確認（復元後に再出現した音声と、残りの音声）。合成IPCだけを使う。
async (page, capturePath) => {
  const results = [], check = (v, msg) => { if (!v) throw Error(msg); };
  const set = patch => page.evaluate(p => Object.assign(window.audioDeletionFixture, p), patch);
  const calls = () => page.evaluate(() => window.dataFixture.calls.filter(v => v.command === "start_data_operation"));
  const preview = () => page.evaluate(() => structuredClone(window.dataFixture.snapshot.audioDeletionPreview));
  const titles = { original: "音声だけの削除を確認", restored: "再出現した音声を確認", remaining: "残りの音声を確認" };
  const dialog = () => page.getByRole("dialog").filter({ has: page.locator("#audio-deletion-title") });
  const heading = kind => dialog().getByRole("heading", { name: titles[kind], exact: true });
  const button = name => dialog().getByRole("button", { name, exact: true });
  const understand = () => dialog().getByRole("checkbox", { name: /対象を確認し、音声の再生/u });
  const unknown = () => dialog().getByRole("checkbox", { name: /一覧にある未登録音声も/u });
  const publish = () => button("確認した音声を削除");
  const paths = () => dialog().getByText("1〜3 / 3 件", { exact: true }).waitFor();
  const importButton = () => page.getByRole("button", { name: "音声を取り込む", exact: true });
  const boot = async (query = "") => {
    await page.goto(`http://127.0.0.1:1420/tests/audio-deletion-browser.html?scenario=restored${query}`);
    await heading("original").waitFor(); await paths();
  };
  const renew = async () => { await button("再出現した音声を確認（まだ削除しない）").click(); await heading("restored").waitFor(); await paths(); };
  const done = async () => {
    await page.locator(".toast-host").getByText(/音声だけを削除しました/u).first().waitFor();
    check(await dialog().count() === 0 || !await dialog().isVisible(), "completed deletion left its confirmation open");
  };
  const fits = async (name, widths = [1200, 900]) => {
    for (const width of widths) {
      await page.setViewportSize({ width, height: 800 });
      await dialog().evaluate(e => { e.scrollTop = e.scrollHeight; });
      check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll("dialog[open], dialog[open] .data-path")].every(e => e.scrollWidth <= e.clientWidth + 1)), `${name} overflows at ${width}px`);
      await page.screenshot({ path: capturePath(`restored-audio-${name}-${width}.png`) });
    }
  };

  await boot("&restart=1");
  const original = await preview();
  check((await dialog().innerText()).includes("復元時の音声利用不可記録です。この記録から音声を削除することはできません"), "restored absence misrepresented as deletion");
  check(await understand().isDisabled() && await button("元の利用不可記録からは削除できません").isDisabled(), "original baseline executable");
  check(await button("音声を未開始のまま保持して中止").count() === 0 && !(await calls()).length, "baseline fake keep or execution");
  await button("音声の残りを再検査").click(); await paths();
  check((await preview()).operationId === original.operationId && await understand().isDisabled(), "refresh silently created deletion consent");
  await fits("baseline");
  await button("閉じる（元の利用不可記録は残る）").click();
  await dialog().waitFor({ state: "hidden" });
  check(await page.evaluate(() => window.audioDeletionFixture.deleted === 0 && window.audioDeletionFixture.items.length === 1), "dismiss removed original history");
  results.push("readonly restored baseline: no deletion or keep, refresh keeps the source, dismissal keeps the record");

  await boot("&unknown=1&restart=1");
  const before = await preview(); await renew(); const after = await preview();
  const text = await dialog().innerText();
  check(after.operationId !== before.operationId && after.sourceOperationId === before.operationId && after.reconfirmationSourceKind === "restored_audio_unavailable" && !after.priorDeletionCompleted, "new consent source identity wrong");
  check(text.includes(before.operationId) && text.includes(after.operationId) && text.includes("削除要求はありません") && !text.includes("は音声削除完了済みです"), "source display fabricated completed deletion");
  check((await calls()).length === 1 && (await calls())[0].args.request.action === "review_remaining" && await page.evaluate(() => window.audioDeletionFixture.deleted === 0), "scope review deleted audio");
  await understand().check(); check(await publish().isDisabled(), "new unregistered scope implicitly accepted");
  await unknown().check();
  const old = await preview(); await button("音声の残りを再検査").click();
  await page.waitForFunction(id => window.dataFixture.snapshot.audioDeletionPreview.confirmationId !== id, old.confirmationId); await paths();
  const fresh = await preview();
  check(old.operationId === fresh.operationId && old.sourceOperationId === fresh.sourceOperationId && !await understand().isChecked() && !await unknown().isChecked() && await publish().isDisabled(), "refresh inherited restored consent");
  await fits("reconfirmation");
  await understand().check(); await unknown().check(); await publish().click(); await done();
  check((await calls()).at(-1).args.request.action === "delete_including_unregistered" && await importButton().isDisabled(), "new policy or restart fence lost");
  check(await page.evaluate(() => window.dataFixture.meetings.length === 1 && window.audioDeletionFixture.deleted === 1), "audio consent deleted the meeting or ran twice");
  results.push("reappeared audio gets new IDs, separate unregistered consent reset by a refresh, one deletion and the restart fence");

  await boot(); await set({ mode: "lostNoCommit" });
  await button("再出現した音声を確認（まだ削除しない）").click();
  await button("同じ音声削除操作の結果を確認").waitFor();
  const request = (await calls())[0].args.request;
  check(await page.evaluate(() => window.audioDeletionFixture.deleted === 0), "lost scope review deleted audio");
  await set({ mode: "success" }); await button("同じ音声削除操作の結果を確認").click();
  await heading("restored").waitFor(); await paths();
  check(JSON.stringify((await calls())[1].args.request) === JSON.stringify(request) && await publish().isDisabled(), "scope replay substituted consent or autoexecuted");
  results.push("a lost review_remaining response replays the identical request without deleting");

  await boot(); await renew();
  await page.evaluate(async () => { const f = window.dataFixture; await f.changed({ audioDeletionPreview: { ...f.snapshot.audioDeletionPreview, reconfirmationSourceKind: "native_audio_deletion" } }); });
  await page.getByText(/音声削除の状態が不正/u).first().waitFor();
  check(await page.getByText(/音声だけを削除しました/u).count() === 0 && (await calls()).length === 1, "inconsistent source kind accepted");
  results.push("a source kind inconsistent with prior completion fails closed");

  await boot(); await renew(); await set({ foreignPage: true });
  await button("音声の残りを再検査").click();
  await page.getByRole("alert").filter({ hasText: "音声削除の状態が不正" }).first().waitFor(); await understand().check();
  check(await publish().isDisabled(), "foreign new-scope page adopted");
  results.push("another meeting's path page cannot authorize the deletion");

  // 途中で止まった削除の残り。同じ操作のまま、長いパスを含む新しい範囲に同意する。
  await page.goto("http://127.0.0.1:1420/tests/audio-deletion-browser.html?scenario=remaining&unknown=1&long=1");
  await heading("original").waitFor(); await paths();
  const stopped = await preview();
  await button("残り音声を確認（まだ削除しない）").click(); await heading("remaining").waitFor(); await paths();
  const rest = await preview();
  check(rest.operationId === stopped.operationId && rest.sourceOperationId === stopped.operationId && rest.reconfirmationSourceKind === "native_audio_pending", "remaining scope changed the operation identity");
  check((await dialog().innerText()).includes(`a-${"あ".repeat(65)}/.mon-delete-audio-31111111-1111-4111-8111-111111111111-r32-199999`), "long reservation path not displayed");
  await fits("remaining");
  await understand().check(); check(await publish().isDisabled(), "remaining scope adopted unregistered audio implicitly");
  await unknown().check(); await publish().click(); await done();
  const last = (await calls()).at(-1).args.request;
  check(last.action === "delete_including_unregistered" && Object.keys(last).sort().join(",") === "action,confirmationId,token", "browser submitted a path or bypassed separate consent");
  results.push("remaining audio keeps the operation, shows long paths without overflow and needs fresh consent");
  return { passed: results.length, results };
}
