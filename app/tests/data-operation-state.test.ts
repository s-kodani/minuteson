import test from "node:test";
import assert from "node:assert/strict";
import { acceptDataSnapshot, assertDataSnapshot, checkedStorageWriteState, dataJobMissing, dataRequest, progressedDataJobs, type DataSnapshot } from "../src/data-operation-state.ts";
const id = (n: number) => `${n}1111111-1111-4111-8111-111111111111`;
const ready = (): DataSnapshot => ({ revision: 2, token: id(1), kind: "restore", phase: "ready", busy: false,
  backupPreview: null, backupReceipt: null, restoreReceipt: null, restartRequired: false, attentionRequired: false, errorMessage: null, retryAllowed: true,
  restorePreview: { confirmationId: id(2), batchId: id(3), archiveId: id(4), meetingTitles: ["会議"], deletedAudioMeetingCount: 0, deletedAudioAssetCount: 0, requiredBytes: 32, availableBytes: 64 } });

test("storage state needs verified native eligibility to offer partial salvage", () => {
  const readOnly = { readOnly: true, reasons: ["保存先の書き込みを停止しました"] };
  assert.deepEqual(checkedStorageWriteState(readOnly), { ...readOnly, salvageAvailable: false });
  for (const salvageAvailable of [true, false]) {
    const state = { ...readOnly, salvageAvailable };
    assert.deepEqual(checkedStorageWriteState(state), state);
  }
  for (const salvageAvailable of [null, undefined, "true", 1]) {
    assert.throws(() => checkedStorageWriteState({ ...readOnly, salvageAvailable }));
  }
  assert.throws(() => checkedStorageWriteState({ ...readOnly, readOnly: false, salvageAvailable: true }));
});

test("data requests retain server-issued token and confirmation, never paths or batch substitutions", () => {
  const s = ready();
  assert.deepEqual(dataRequest(s, "publish"), { token: id(1), confirmationId: id(2), action: "publish" });
  assert.deepEqual(dataRequest(s, "refresh"), { token: id(1), confirmationId: id(2), action: "refresh" });
});
test("old revisions do not replace a newer data confirmation and same revision conflicts fail closed", () => {
  const s = ready(), newer = structuredClone(s); newer.revision++; newer.restorePreview!.confirmationId = id(5);
  assert.equal(acceptDataSnapshot(newer, s), newer);
  assert.equal(acceptDataSnapshot(s, structuredClone(s)), s);
  assert.throws(() => acceptDataSnapshot(s, { ...s, phase: "failed" }));
});
test("incomplete, unsafe capacities and wrong result identity cannot be confirmation capabilities", () => {
  for (const change of [ { token: null }, { restorePreview: null }, { busy: true }, { kind: "backup" } ]) assert.throws(() => assertDataSnapshot({ ...ready(), ...change } as DataSnapshot));
  const huge = ready(); huge.restorePreview!.requiredBytes = Number.MAX_SAFE_INTEGER + 1;
  assert.throws(() => assertDataSnapshot(huge));
  const short = ready(); short.restorePreview!.availableBytes = 0;
  assert.throws(() => dataRequest(short, "publish"));
  assert.doesNotThrow(() => dataRequest(short, "refresh"));
});
test("failed or cancelled restore requires refreshed confirmation before publication", () => {
  for (const phase of ["failed", "cancelled"]) {
    const s = { ...ready(), phase };
    assert.throws(() => dataRequest(s, "publish"));
    assert.doesNotThrow(() => dataRequest(s, "refresh"));
  }
});
test("completed restore can report unknown historic merge counts without fabricating them", () => {
  const s = { ...ready(), phase: "completed", retryAllowed: false,
    restoreReceipt: { batchId: id(3), archiveId: id(4), meetingIds: [id(5)], deletedAudioMeetingCount: 0, deletedAudioAssetCount: 0, alreadyPublished: true } };
  assert.doesNotThrow(() => assertDataSnapshot(s));
  assert.throws(() => dataRequest(s, "publish"));
  assert.throws(() => assertDataSnapshot({ ...s, restoreReceipt: { ...s.restoreReceipt, batchId: id(6) } }));
  assert.throws(() => assertDataSnapshot({ ...s, restoreReceipt: { ...s.restoreReceipt, meetingIds: [id(5), id(5)] } }));
});
test("a preview is never shown as completed backup and uncertain publication never retries", () => {
  const s: DataSnapshot = { ...ready(), kind: "backup", restorePreview: null, backupPreview: { confirmationId: id(2), destination: "/outside/test.monbackup", replacesExisting: true } };
  assert.doesNotThrow(() => dataRequest(s, "publish"));
  assert.throws(() => dataRequest(s, "refresh"));
  assert.throws(() => assertDataSnapshot({ ...s, phase: "completed", retryAllowed: false }));
  assert.throws(() => dataRequest({ ...s, phase: "attention", attentionRequired: true, retryAllowed: false }, "publish"));
});
test("valid receipt is terminal, not a busy partial publication", () => {
  const s: DataSnapshot = { ...ready(), kind: "backup", phase: "completed", retryAllowed: false, restorePreview: null,
    backupPreview: { confirmationId: id(2), destination: "/outside/test.monbackup", replacesExisting: false },
    backupReceipt: { archiveId: id(4), meetingCount: 1, assetCount: 0, deletedAudioMeetingCount: 0, deletedAudioAssetCount: 0, size: 128, sha256: "a".repeat(64) } };
  assert.doesNotThrow(() => assertDataSnapshot(s));
  assert.throws(() => assertDataSnapshot({ ...s, busy: true }));
  assert.throws(() => assertDataSnapshot({ ...s, attentionRequired: true }));
});

test("deleted source counts are explicit and cannot be confused with recreatable PCM", () => {
  const base: DataSnapshot = { ...ready(), kind: "backup", phase: "completed", retryAllowed: false, restorePreview: null,
    backupReceipt: { archiveId: id(4), meetingCount: 2, assetCount: 3, deletedAudioMeetingCount: 1, deletedAudioAssetCount: 4, size: 1024, sha256: "a".repeat(64) } };
  assert.doesNotThrow(() => assertDataSnapshot(base));
  for (const change of [{ deletedAudioMeetingCount: -1 }, { deletedAudioMeetingCount: 3 }, { deletedAudioMeetingCount: 0 }, { deletedAudioAssetCount: 1.5 }, { deletedAudioAssetCount: undefined }]) {
    assert.throws(() => assertDataSnapshot({ ...base, backupReceipt: { ...base.backupReceipt!, ...change } }));
  }
});

test("deleted-audio restore preview requires bounded explicit counts, never silent defaults", () => {
  const s = ready(); Object.assign(s.restorePreview!, { deletedAudioMeetingCount: 1, deletedAudioAssetCount: 4 });
  assert.doesNotThrow(() => assertDataSnapshot(s));
  assert.doesNotThrow(() => dataRequest(s, "publish"));
  for (const change of [{ deletedAudioMeetingCount: -1 }, { deletedAudioMeetingCount: 2 }, { deletedAudioMeetingCount: 0 }, { deletedAudioAssetCount: 1.5 }, { deletedAudioAssetCount: undefined }, { deletedAudioAssetCount: Number.MAX_SAFE_INTEGER + 1 }]) {
    assert.throws(() => assertDataSnapshot({ ...s, restorePreview: { ...s.restorePreview!, ...change } }));
  }
});
test("deleted-audio restore terminal replay keeps the preview's exact unavailable counts", () => {
  const s = ready(); Object.assign(s.restorePreview!, { deletedAudioMeetingCount: 1, deletedAudioAssetCount: 4 });
  Object.assign(s, { phase: "completed", retryAllowed: false,
    restoreReceipt: { batchId: id(3), archiveId: id(4), meetingIds: [id(5)], alreadyPublished: true, deletedAudioMeetingCount: 1, deletedAudioAssetCount: 4 } });
  assert.doesNotThrow(() => assertDataSnapshot(s));
  for (const change of [{ deletedAudioMeetingCount: 0, deletedAudioAssetCount: 0 }, { deletedAudioAssetCount: 3 }, { deletedAudioMeetingCount: 2 }, { deletedAudioAssetCount: undefined }]) {
    assert.throws(() => assertDataSnapshot({ ...s, restoreReceipt: { ...s.restoreReceipt!, ...change } }));
  }
  assert.doesNotThrow(() => assertDataSnapshot({ ...s, restorePreview: null }));
  assert.throws(() => assertDataSnapshot({ ...s, restorePreview: null, restoreReceipt: { ...s.restoreReceipt!, deletedAudioMeetingCount: 0 } }));
});

test("a running progress notice replaces only its own job row", () => {
  const running = (revision: number, completed: number): DataSnapshot => ({ ...ready(), phase: "publishing", busy: true, retryAllowed: false, revision,
    progress: { stage: "copying_restore", completed, total: 10, unit: "files" } });
  const other = { snapshot: { ...ready(), token: id(6) }, startedAtMs: 1, finishedAtMs: null };
  const jobs = [other, { snapshot: running(5, 1), startedAtMs: 2, finishedAtMs: null }];
  const next = running(6, 2);
  // Rust の一覧を読み直した行（同じ状態と、変わらない開始時刻）と等しい。
  assert.deepEqual(progressedDataJobs(jobs, next), [other, { snapshot: next, startedAtMs: 2, finishedAtMs: null }]);
  assert.deepEqual(progressedDataJobs(jobs, running(4, 0)), jobs);
  // 終わった処理は終了時刻も変わるので、手元では作らない。
  assert.deepEqual(progressedDataJobs(jobs, { ...running(6, 2), busy: false }), jobs);
  assert.deepEqual(progressedDataJobs(jobs, null), jobs);
  assert.equal(dataJobMissing(jobs, next), false);
  assert.equal(dataJobMissing([other], next), true);
  assert.equal(dataJobMissing([], { ...next, kind: "deletion" }), false);
});
