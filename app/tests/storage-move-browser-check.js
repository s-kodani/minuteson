// CLI-first mocked IPC verification; no live recording or filesystem mutation.
async (page) => {
  const results = [];
  const check = (value, message) => { if (!value) throw Error(message); };
  const region = () => page.getByRole("region", { name: "データと保存" });
  const dialog = () => page.getByRole("dialog");
  const set = values => page.evaluate(v => Object.assign(window.dataFixture, v), values);
  const count = () => page.evaluate(() => window.dataFixture.calls.filter(c => c.command === "start_data_operation").length);
  const boot = async () => {
    await page.reload();
    await page.getByRole("button", { name: "設定", exact: true }).click();
    await region().getByRole("button", { name: "会議保存先を変更", exact: true }).waitFor();
  };
  const choose = async () => { await region().getByRole("button", { name: "会議保存先を変更", exact: true }).click(); await dialog().waitFor(); };
  const publish = () => dialog().getByRole("button", { name: "コピーして保存先を切替", exact: true }).click();
  const cleanup = () => dialog().getByRole("checkbox", { name: "移動後にコピー元のデータを削除する", exact: true });
  const finished = () => region().getByRole("alert").filter({ hasText: "保存先切替の書込停止中です" }).waitFor();
  const stopChoice = () => page.getByRole("dialog", { name: "データ操作の安全な取消を確認", exact: true });
  const stop = async () => { await region().getByRole("button", { name: "処理を取り消す", exact: true }).click(); await stopChoice().getByRole("button", { name: "取消を要求して停止を待つ", exact: true }).click(); };
  const waitMoveAvailable = () => page.waitForFunction(() => [...document.querySelectorAll('.data-save button')].some(b => b.textContent === '会議保存先を変更' && !b.disabled));

  await boot(); await set({ previewMode: "delay" });
  await region().getByRole("button", { name: "会議保存先を変更", exact: true }).click();
  const preparationBar = region().getByRole("progressbar", { name: /会議の件数と移動先の空き容量を確認中/ });
  await preparationBar.waitFor();
  check(await preparationBar.getAttribute("value") === null, "preparation showed a percentage without a total");
  check(await dialog().count() === 0 && await count() === 0, "preparation opened confirmation or started a copy");
  await page.evaluate(() => window.dataFixture.complete());
  await dialog().waitFor();
  const body = await dialog().innerText();
  check(body.includes("/safe/root") && body.includes("/safe/chosen/MON-meetings-new") && body.includes("会議 3 件・ファイル 8 件") && body.includes("モデルと起動設定は移動しません"), "move review lacks roots/count/scope");
  check(await count() === 0, "move published before explicit confirmation");
  check(await cleanup().isChecked() && body.includes("元の保存先の会議DBと照合済みの登録ファイルを削除"), "review does not explain the checked source cleanup");
  await page.waitForFunction(() => document.querySelector(".move-cleanup-option input:enabled"));
  await page.screenshot({ path: "output/playwright/storage-move-review.png" });
  await page.keyboard.press("Escape"); await dialog().waitFor({ state: "hidden" });
  await page.waitForFunction(() => document.activeElement?.textContent === "会議保存先を変更");
  check(await count() === 0, "Escape published move");
  results.push("indeterminate preparation, review roots/count/scope, no auto-publication, Escape and focus");

  await boot(); await set({ previewMode: "capacity" }); await choose();
  check(await dialog().getByRole("button", { name: "コピーして保存先を切替", exact: true }).isDisabled(), "capacity shortage admitted");
  const before = await page.evaluate(() => window.dataFixture.snapshot.relocationPreview);
  await dialog().getByRole("button", { name: "同じ保存先を再確認", exact: true }).click(); await dialog().waitFor();
  const after = await page.evaluate(() => window.dataFixture.snapshot.relocationPreview);
  check(before.operationId === after.operationId && before.confirmationId !== after.confirmationId, "refresh lost operation or retained stale confirmation");
  await publish(); await finished();
  check(await page.evaluate(() => window.dataFixture.lastRequest.action) === "publish_and_delete_source", "checked source cleanup was not bound to publication");
  check(await region().getByRole("button", { name: "バックアップを作成", exact: true }).isDisabled(), "backup enabled after retirement");
  check(await page.getByRole("region", { name: "登録した声の自動適用", exact: true }).getByRole("spinbutton", { name: "類似度の下限", exact: true }).isDisabled(), "editing enabled after retirement");
  check((await region().innerText()).includes("/safe/app-data/models"), "model root lost");
  check(await page.evaluate(() => window.dataFixture.published) === 1, "move duplicated");
  await page.screenshot({ path: "output/playwright/storage-move-restart.png" });
  results.push("capacity refusal, refreshed same operation, single cutover and restart write lock");

  await boot(); await choose();
  await cleanup().uncheck();
  check((await dialog().innerText()).includes("元の保存先の会議データを残します"), "opt-out did not show retention");
  await page.screenshot({ path: "output/playwright/storage-move-review-keep-source.png" });
  await publish(); await finished();
  check(await page.evaluate(() => window.dataFixture.lastRequest.action) === "publish", "unchecking source cleanup still sent deletion consent");
  results.push("source deletion is initially checked, described, and can be opted out");

  await boot(); await set({ mode: "lostDelay", suppressEvents: true }); await choose(); await publish();
  await page.waitForFunction(() => window.dataFixture.snapshot.phase === "copying");
  check(await page.getByRole("region", { name: "登録した声の自動適用", exact: true }).getByRole("spinbutton", { name: "類似度の下限", exact: true }).isDisabled(), "lost RPC unlocked running copy");
  await page.evaluate(() => window.dataFixture.complete()); await finished();
  check(await page.evaluate(() => window.dataFixture.published) === 1 && await count() === 1, "lost response resubmitted or duplicated");
  results.push("lost response and suppressed events recover through snapshot without duplicate");

  await boot(); await set({ mode: "directDelay" }); await choose(); await publish();
  const copyBar = region().getByRole("progressbar", { name: /コピー中/ });
  await copyBar.waitFor();
  check(await copyBar.getAttribute("value") === null, "unknown copy total was shown as a percentage");
  const cancelButton = region().getByRole("button", { name: "処理を取り消す", exact: true });
  const gapBeforeCancel = () => cancelButton.evaluate(button => {
    const progress = button.closest(".data-save").querySelector(".relocation-progress");
    const bottom = (progress.querySelector("small") ?? progress.querySelector("progress")).getBoundingClientRect().bottom;
    return button.getBoundingClientRect().top - bottom;
  });
  await cancelButton.scrollIntoViewIfNeeded();
  const unknownGap = await gapBeforeCancel();
  check(unknownGap === 18, "unknown copy total did not use the existing 18px spacing");
  await page.screenshot({ path: "output/playwright/storage-move-progress-without-capacity.png" });
  await page.evaluate(() => window.dataFixture.changed({
    progress: { stage: "relocation_copy", completed: 4 * 1024 * 1024, total: 16 * 1024 * 1024, unit: "bytes" },
  }));
  await page.waitForFunction(() => document.querySelector(".data-save progress")?.getAttribute("value") === String(4 * 1024 * 1024));
  check((await region().innerText()).includes("4 MiB / 16 MiB"), "copy byte counts missing");
  await cancelButton.scrollIntoViewIfNeeded();
  check(await gapBeforeCancel() === unknownGap, "byte counts changed the spacing before cancel");
  await page.screenshot({ path: "output/playwright/storage-move-progress-with-capacity.png" });
  await page.evaluate(() => window.dataFixture.changed({
    progress: { stage: "relocation_verify_target", completed: 0, total: null, unit: "bytes" },
  }));
  const verifyBar = region().getByRole("progressbar", { name: /移動先の内容を検証中/ });
  await verifyBar.waitFor();
  check(await verifyBar.getAttribute("value") === null, "verification reused the copy percentage");
  await stop();
  check(await page.getByRole("region", { name: "登録した声の自動適用", exact: true }).getByRole("spinbutton", { name: "類似度の下限", exact: true }).isDisabled(), "cancellation unlocked running copy");
  await page.evaluate(() => window.dataFixture.complete()); await stopChoice().waitFor({ state: "hidden" });
  await waitMoveAvailable();
  check(await region().getByRole("progressbar").count() === 0, "finished cancellation left a progress bar");
  check(await region().getByRole("button", { name: "未完了移動を確認", exact: true }).count() === 0, "discarded copy was presented as a legacy pending move");
  check(await page.evaluate(() => window.dataFixture.published) === 0, "cancel selected partial target");
  check(!(await region().innerText()).includes("保存先を切り替えました。"), "partial copy claimed completed");
  results.push("cancel waits for actual completion and leaves the old selection usable");

  await boot(); await set({ mode: "stale" }); await choose(); await publish();
  await page.getByRole("complementary", { name: "通知", exact: true }).getByRole("alert").filter({ hasText: "確認後に会議・編集・音声が変更" }).waitFor();
  await region().getByRole("button", { name: "確認内容を開く", exact: true }).click();
  check(await dialog().getByRole("button", { name: "コピーして保存先を切替", exact: true }).isDisabled(), "failed preview reusable without refresh");
  await set({ mode: "success" }); await dialog().getByRole("button", { name: "同じ保存先を再確認", exact: true }).click(); await dialog().waitFor(); await publish(); await finished();
  results.push("changed content refuses stale confirmation, refresh admits new confirmation");

  await boot(); await set({ mode: "cancelRace" }); await choose(); await publish();
  await stop();
  await page.evaluate(() => window.dataFixture.complete()); await stopChoice().waitFor({ state: "hidden" }); await finished();
  check(await page.evaluate(() => window.dataFixture.published) === 1, "late cancel erased committed cutover");
  results.push("durable selection wins over late cancellation");

  await boot(); await set({ mode: "forged" }); await choose(); await publish();
  await page.getByRole("complementary", { name: "通知", exact: true }).getByRole("alert").filter({ hasText: "状態が不正" }).waitFor();
  check(await page.getByRole("region", { name: "登録した声の自動適用", exact: true }).getByRole("spinbutton", { name: "類似度の下限", exact: true }).isDisabled(), "forged receipt unlocked writes");
  check(await page.evaluate(() => window.dataFixture.published) === 0, "forged receipt published");
  results.push("foreign receipt rejected, unknown IPC state locks writes");

  await boot();
  await page.evaluate(async () => {
    window.dataFixture.keptMoves = [{
      operationId: crypto.randomUUID(), source: "/safe/root", destination: "/safe/chosen/interrupted-copy",
      decisionPending: false, interrupted: true,
    }];
    await window.dataFixture.changed({});
  });
  await region().getByRole("alert").filter({ hasText: "保存先の変更が中断されました" }).waitFor();
  await region().getByText("保持した途中コピー（1 件）", { exact: true }).click();
  check((await region().innerText()).includes("/safe/chosen/interrupted-copy"), "interrupted destination missing");
  await waitMoveAvailable();
  results.push("interrupted copy stays visible and permits a new move");

  const pendingReview = async options => {
    await boot();
    await page.evaluate(async values => {
      Object.assign(window.dataFixture, values);
      window.dataFixture.pendingMove = { operationId: crypto.randomUUID(), confirmationId: crypto.randomUUID(), source: "/safe/root", destination: "/safe/chosen/retained-copy", meetingCount: 3, requiredBytes: 67108864, availableBytes: 1073741824 };
      await window.dataFixture.changed({});
    }, options);
    await region().getByRole("button", { name: "未完了移動を確認", exact: true }).click();
    await dialog().waitFor();
  };
  await pendingReview({});
  check(await cleanup().count() === 0, "legacy unfinished move offered to delete the old source without new consent");
  check((await dialog().innerText()).includes("2 / 8"), "partial verified progress not displayed");
  check(await count() === 0, "review automatically resumed");
  await dialog().getByRole("button", { name: "照合して移動を続行", exact: true }).click(); await finished();
  check(await page.evaluate(() => window.dataFixture.published) === 1, "pending resume duplicated or did not select");
  results.push("pending review requires explicit resume and shows actual verified progress");

  await pendingReview({ resumeAllowed: false });
  await page.waitForFunction(() => [...document.querySelectorAll('dialog[open] button')].some(b => b.textContent === '保持して移動を中止' && !b.disabled));
  check(await dialog().getByRole("button", { name: "照合して移動を続行", exact: true }).isDisabled(), "changed source permits resume");
  check((await dialog().innerText()).includes("ファイル 確認不可 件"), "unknown file count fabricated");
  check(!await dialog().getByRole("button", { name: "保持して移動を中止", exact: true }).isDisabled(), "non-destructive keep blocked by unknown source");
  await page.screenshot({ path: "output/playwright/storage-move-pending-review.png" });
  await dialog().getByRole("button", { name: "保持して移動を中止", exact: true }).click();
  await page.getByRole("complementary", { name: "通知", exact: true }).getByRole("status").filter({ hasText: "途中コピーを保持して移動を中止しました" }).waitFor();
  await waitMoveAvailable();
  check(!await region().getByRole("button", { name: "会議保存先を変更", exact: true }).isDisabled(), "keep did not release pending move");
  check(!await page.getByRole("region", { name: "登録した声の自動適用", exact: true }).getByRole("spinbutton", { name: "類似度の下限", exact: true }).isDisabled(), "keep incorrectly retires old root");
  await region().getByText("保持した途中コピー（1 件）", { exact: true }).click();
  check((await region().innerText()).includes("/safe/chosen/retained-copy") && (await region().innerText()).includes("保持して中止済み"), "kept copy history lost");
  check(await page.evaluate(() => window.dataFixture.published) === 0, "keep selected old partial copy");
  await page.screenshot({ path: "output/playwright/storage-move-retained.png" });
  results.push("changed source blocks resume; keep preserves old root writes and copy history");

  await pendingReview({});
  const oldId = await page.evaluate(() => window.dataFixture.snapshot.relocationPreview.confirmationId);
  await dialog().getByRole("button", { name: "同じ保存先を再確認", exact: true }).click(); await dialog().waitFor();
  check(await page.evaluate(() => window.dataFixture.snapshot.relocationPreview.confirmationId) !== oldId, "pending refresh retained stale confirmation");
  await page.keyboard.press("Escape"); await dialog().waitFor({ state: "hidden" });
  check(await count() === 1 && await page.evaluate(() => window.dataFixture.pendingMove !== null), "dismiss cleared durable pending intent");
  results.push("pending refresh issues fresh confirmation; Escape discards review only");

  await pendingReview({ reviewLost: true, suppressEvents: true, resumeAllowed: false, mode: "lost" });
  await dialog().getByRole("button", { name: "保持して移動を中止", exact: true }).click();
  await page.getByRole("complementary", { name: "通知", exact: true }).getByRole("status").filter({ hasText: "途中コピーを保持して移動を中止しました" }).waitFor();
  check(await count() === 1 && await page.evaluate(() => window.dataFixture.keptMoves.length) === 1, "lost keep result duplicated durable decision");
  await waitMoveAvailable();
  check(!await region().getByRole("button", { name: "会議保存先を変更", exact: true }).isDisabled(), "lost keep acknowledgement remains locked after verified read");
  results.push("lost pending review and keep replies recover via read without duplicate");
  return results;
}
