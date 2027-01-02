// 確認の応答だけを失い、あとの通知で受付を確かめられたとき、受付不明の警告は消える。合成IPCだけを使う。
async (page, _capturePath, detailUI) => {
  const warning = page.getByRole("alert").filter({ hasText: "確認の受付を確定できません" });
  await detailUI.openMeetingRow();
  const trigger = page.getByRole("menuitem", { name: "既存会議の音声だけを削除", exact: true });
  await trigger.waitFor();
  await page.evaluate(() => { window.audioDeletionFixture.reviewLost = true; });
  await trigger.click();
  await page.getByRole("dialog", { name: "音声だけを削除", exact: true }).waitFor();
  // 表示を閉じる動きの間は待つ。
  await warning.waitFor({ state: "hidden", timeout: 5000 });
  return { passed: 1, results: ["a verified confirmation clears the unknown-response warning"] };
}
