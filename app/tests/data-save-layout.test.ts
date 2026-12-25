import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const panel = readFileSync(new URL("../src/data-save.tsx", import.meta.url), "utf8");
test("data settings keep backup and restore in order with the active storage path", () => {
  const row = panel.slice(panel.indexOf('className="analysis-actions data-save-primary-actions"'), panel.indexOf('{storage && <>'));
  assert.match(panel, /会議保存先:.*storage.meetingRoot/);
  assert.ok(row.indexOf("バックアップを作成") < row.indexOf("バックアップから追加復元"));
  assert.doesNotMatch(panel, />状態を再確認<\/button>/);
});
test("backup and restore notices describe current saved documents without removed draft or evidence UI", () => {
  assert.match(panel, /登録人物・声を保存します/);
  assert.match(panel, /保存済み文書と音声の欠落情報/);
  assert.doesNotMatch(panel, /本文・根拠|根拠・下書き|議事録・下書き/);
});
test("removing manual status refresh preserves automatic verification and uncertain-operation recovery", () => {
  const operation = readFileSync(new URL("../src/data-operation.ts", import.meta.url), "utf8");
  assert.match(operation, /observeSnapshots<unknown>/);
  assert.match(operation, /unsettled: \(\) => failures\.current\.size > 0/);
  assert.match(operation, /intervalMs: 1000, recoveryOnly: true, invalidations: true, schedule: browserSchedule, focus: browserFocus/);
  assert.match(panel, /同じ操作の結果を確認/);
  assert.doesNotMatch(panel, /会議保存先を変更|未完了移動を確認/);
});
test("data availability must be read for the current snapshot revision before its next phase", () => {
  const operation = readFileSync(new URL("../src/data-operation.ts", import.meta.url), "utf8");
  // 進み具合以外が変わった状態では、以前の受付可否を使わない。
  assert.match(operation, /const stateKey = [^\n]+revision: 0, progress: null/);
  assert.match(operation, /const changed = stateKey\(value\) !== stateKey\(current\.current\);/);
  assert.match(operation, /if \(changed\) setAvailability\(null\)/);
  assert.match(operation, /epoch === readEpoch\.current && stateKey\(current\.current\) === key/);
  assert.match(operation, /invoke<DataAvailability>\("get_data_operation_availability"\)/);
});
test("historical acquisition notifications no longer run background delivery from the main window", () => {
  const main = readFileSync(new URL("../src/main.tsx", import.meta.url), "utf8");
  assert.doesNotMatch(main, /ArchivedInputNotices|RecordingInputNotice|recording-recovered/);
});
