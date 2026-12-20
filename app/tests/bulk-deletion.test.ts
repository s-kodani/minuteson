import test from "node:test";
import assert from "node:assert/strict";
import { runBulk, bulkNotStartedNote, type BulkContext, type BulkRunResult } from "../src/bulk-deletion.ts";
import { audioBulkSpec, meetingBulkSpec } from "../src/bulk-deletion-specs.ts";
import { DeletionExchange } from "../src/deletion-exchange.ts";
import type { DataSnapshot } from "../src/data-operation-state.ts";
import type { DeletionPreview } from "../src/deletion-state.ts";
import type { AudioDeletionPreview } from "../src/audio-deletion-operation-state.ts";

const uuid = (n: number) => `${n.toString(16).padStart(8, "0")}-1111-4111-8111-111111111111`;
const idle: DataSnapshot = { revision: 1, token: null, kind: null, phase: "idle", busy: false, backupPreview: null, backupReceipt: null, restorePreview: null, restoreReceipt: null, deletionPreview: null, deletionReceipt: null, audioDeletionPreview: null, audioDeletionReceipt: null, restartRequired: false, errorMessage: null, attentionRequired: false, retryAllowed: false };
const targets = [1, 2, 3].map(n => ({ id: uuid(n), title: `会議${n}` }));
type Mode = "ok" | "unregistered" | "refuse" | "refuse-start" | "fail" | "attention" | "unknown" | "restart";
const notStarted = (kind: "deletion" | "audio_deletion") => ({ code: kind === "audio_deletion" ? "audio_deletion_not_started" : "meeting_deletion_not_started", message: "確認の直前に対象会議の処理が始まりました", operationId: null, retryDisposition: "not_started" });
const notStartedMessage = "確認の直前に対象会議の処理が始まりました";

/** 最小の模擬ネイティブ。処理の結果は、製品と同じく後から状態の通知で届く。 */
function harness(kind: "deletion" | "audio_deletion", modes: Record<string, Mode> = {}) {
  let snapshot = idle, revision = 1, counter = 100;
  const calls: string[] = [], order: string[] = [];
  const listeners = new Set<() => void>();
  const notify = () => { for (const listener of [...listeners]) listener(); };
  const change = (patch: Partial<DataSnapshot>) => { snapshot = { ...snapshot, ...patch, revision: ++revision }; };
  const later = (patch: Partial<DataSnapshot>) => setImmediate(() => { change(patch); notify(); });
  const audio = kind === "audio_deletion";
  const makePreview = (meetingId: string, mode: Mode): DeletionPreview | AudioDeletionPreview => audio
    ? { confirmationId: uuid(++counter), operationId: uuid(++counter), meetingId, sourceOperationId: null, reconfirmationSourceKind: null, phase: "review", pending: false, executeAllowed: true, resumeReason: null, keepAllowed: false, reconfirmationAllowed: false, includeUnregisteredRecorded: null, pathCount: 2, processedFiles: 0, audioFiles: 1, audioBytes: 4, missingAudioFiles: 0, changedAudioFiles: 0, unregisteredAudioFiles: mode === "unregistered" ? 1 : 0, unclassifiedFiles: 1, retained: { analysisRevisions: 1, utterances: 1, minutesRevisions: 1, drafts: 1, jobs: 0, externalExportRecords: 0 }, tracks: [], priorDeletionCompleted: false }
    : { scopeMode: "directory", targetDirectory: `/synthetic/${meetingId}`, confirmationId: uuid(++counter), operationId: uuid(++counter), meetingId, title: "会議", phase: "review", pending: false, executeAllowed: true, resumeReason: null, keepAllowed: false, pathCount: 3, processedPaths: 0, fileCount: 1, missingCount: 0, changedCount: 0, unregisteredCount: mode === "unregistered" ? 1 : 0, bytes: 1, rowCount: 1, rowPhaseCommitted: false };
  const native = async (command: string, args: { meetingId?: string; request?: { token: string; confirmationId: string; action: string }; token?: string }) => {
    if (command.startsWith("review_")) order.push(`review:${args.meetingId}`);
    calls.push(command === "review_meeting_deletion" || command === "review_meeting_audio_deletion" ? `review:${args.meetingId}` : command === "start_data_operation" ? `start:${args.request!.action}` : command);
    if (command.startsWith("review_")) {
      const mode = modes[args.meetingId!] ?? "ok";
      if (mode === "refuse") throw notStarted(kind);
      const preview = makePreview(args.meetingId!, mode);
      change({ ...idle, kind, token: uuid(++counter), phase: "verifying", busy: true });
      later(audio ? { phase: "ready", busy: false, retryAllowed: true, audioDeletionPreview: preview as AudioDeletionPreview } : { phase: "ready", busy: false, retryAllowed: true, deletionPreview: preview as DeletionPreview });
      return snapshot;
    }
    if (command === "cancel_data_operation") { change({ phase: "cancelled", busy: false, retryAllowed: false, deletionPreview: null, audioDeletionPreview: null }); return snapshot; }
    if (command === "start_data_operation") {
      const p = (audio ? snapshot.audioDeletionPreview : snapshot.deletionPreview)!;
      assert.equal(args.request!.confirmationId, p.confirmationId);
      const mode = modes[p.meetingId] ?? "ok";
      if (mode === "unknown") throw new Error("通信が切れました");
      if (mode === "refuse-start") throw notStarted(kind);
      change({ phase: "deleting", busy: true, retryAllowed: false });
      setImmediate(() => {
        if (mode === "fail") change({ phase: "failed", busy: false, retryAllowed: true, errorMessage: "ファイルを削除できませんでした。" });
        else if (mode === "attention") change(audio ? { phase: "attention", busy: false, attentionRequired: true, errorMessage: "途中で止まりました", audioDeletionPreview: { ...p, phase: "files", pending: true, executeAllowed: false, processedFiles: 1, includeUnregisteredRecorded: false } as AudioDeletionPreview } : { phase: "attention", busy: false, attentionRequired: true, errorMessage: "途中で止まりました", deletionPreview: { ...p, phase: "files", pending: true, executeAllowed: false, processedPaths: 1 } as DeletionPreview });
        else if (audio) change({ phase: "completed", busy: false, retryAllowed: false, restartRequired: mode === "restart", audioDeletionPreview: { ...(p as AudioDeletionPreview), phase: "completed", pending: false, executeAllowed: false, processedFiles: 1, includeUnregisteredRecorded: false }, audioDeletionReceipt: { operationId: p.operationId, meetingId: p.meetingId, audioDeleted: true, retained: false, historyRetained: true, restartRequired: mode === "restart" } });
        else change({ phase: "completed", busy: false, retryAllowed: false, restartRequired: mode === "restart", deletionPreview: { ...(p as DeletionPreview), phase: "completed", pending: false, executeAllowed: false, keepAllowed: false, processedPaths: 3, rowPhaseCommitted: true }, deletionReceipt: { operationId: p.operationId, meetingId: p.meetingId, deleted: true, retained: false, restartRequired: mode === "restart" } });
        notify();
      });
      return snapshot;
    }
    throw Error(`unexpected ${command}`);
  };
  const context: BulkContext = {
    operation: { getSnapshot: () => snapshot, accept: next => { snapshot = next; notify(); }, subscribe: listener => { listeners.add(listener); return () => { listeners.delete(listener); }; } },
    exchange: new DeletionExchange(audio ? "audio_deletion_not_started" : "meeting_deletion_not_started"),
    spec: audio ? audioBulkSpec : meetingBulkSpec,
    afterCompleted: (_snapshot, id) => { order.push(`done:${id}`); },
  };
  return { context, calls, order, native, waiting: () => listeners.size };
}

async function withNative<T>(native: (command: string, args: never) => Promise<unknown>, run: () => Promise<T>): Promise<T> {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  Object.defineProperty(globalThis, "window", { configurable: true, value: { __TAURI_INTERNALS__: { invoke: native } } });
  try { return await run(); }
  finally { if (previous) Object.defineProperty(globalThis, "window", previous); else Reflect.deleteProperty(globalThis, "window"); }
}
const run = (h: ReturnType<typeof harness>, signal = new AbortController().signal, progress: (n: number) => void = () => {}) =>
  withNative(h.native as never, () => runBulk(h.context, targets, progress, signal));
const ids = (items: { id: string }[]) => items.map(item => item.id);

for (const kind of ["deletion", "audio_deletion"] as const) {
  test(`${kind}: every meeting is reviewed then started with publish, one at a time, in order`, async () => {
    const h = harness(kind), steps: number[] = [];
    const result = await run(h, undefined, n => steps.push(n));
    assert.deepEqual(h.calls, targets.flatMap(t => [`review:${t.id}`, "start:publish"]));
    assert.deepEqual(ids(result.succeeded), ids(targets));
    assert.deepEqual([result.failures, result.notStarted, result.stoppedReason], [[], [], null]);
    assert.deepEqual(steps, [1, 2, 3]);
    // 完了の受領は、次の会議の確認が始まる前に後処理へ渡す。
    assert.deepEqual(h.order, targets.flatMap(t => [`review:${t.id}`, `done:${t.id}`]));
  });

  if (kind === "deletion") test("deletion: a meeting with unregistered files is cancelled and reported, and the rest continues", async () => {
    const h = harness(kind, { [targets[1].id]: "unregistered" });
    const result = await run(h);
    assert.deepEqual(h.calls, [`review:${targets[0].id}`, "start:publish", `review:${targets[1].id}`, "cancel_data_operation", `review:${targets[2].id}`, "start:publish"]);
    assert.deepEqual(ids(result.succeeded), [targets[0].id, targets[2].id]);
    assert.equal(result.failures.length, 1);
    assert.match(result.failures[0].reason, /1件ずつの削除で確かめてください/);
    assert.equal(result.stoppedReason, null);
  });

  // 1件ずつの音声のみ削除（audioDeletionSimplePublishRequest）と同じく、未登録の音声も自動で対象に含める。
  if (kind === "audio_deletion") test("audio_deletion: unregistered audio is included automatically like the single-item confirmation", async () => {
    const h = harness(kind, { [targets[1].id]: "unregistered" });
    const result = await run(h);
    assert.deepEqual(h.calls, [`review:${targets[0].id}`, "start:publish", `review:${targets[1].id}`, "start:delete_including_unregistered", `review:${targets[2].id}`, "start:publish"]);
    assert.deepEqual(ids(result.succeeded), ids(targets));
    assert.deepEqual([result.failures, result.notStarted, result.stoppedReason], [[], [], null]);
  });

  test(`${kind}: a review refused before anything started fails only that meeting`, async () => {
    const h = harness(kind, { [targets[0].id]: "refuse" });
    const result = await run(h);
    assert.deepEqual(ids(result.succeeded), [targets[1].id, targets[2].id]);
    assert.equal(result.failures[0].id, targets[0].id);
    assert.equal(result.failures[0].reason, notStartedMessage);
    assert.equal(result.stoppedReason, null);
  });

  test(`${kind}: a start refused before it began cancels the leftover review and the rest continues`, async () => {
    const h = harness(kind, { [targets[0].id]: "refuse-start" });
    const result = await run(h);
    assert.deepEqual(h.calls.slice(0, 4), [`review:${targets[0].id}`, "start:publish", "cancel_data_operation", `review:${targets[1].id}`]);
    assert.deepEqual(ids(result.succeeded), [targets[1].id, targets[2].id]);
    assert.equal(result.failures[0].reason, notStartedMessage);
    assert.equal(result.stoppedReason, null);
  });

  test(`${kind}: a failed execution is reported and the rest continues`, async () => {
    const h = harness(kind, { [targets[1].id]: "fail" });
    const result = await run(h);
    assert.deepEqual(ids(result.succeeded), [targets[0].id, targets[2].id]);
    assert.equal(result.failures[0].reason, "ファイルを削除できませんでした。");
    assert.equal(result.stoppedReason, null);
  });

  test(`${kind}: a partly finished record stops the batch and nothing after it starts`, async () => {
    const h = harness(kind, { [targets[0].id]: "attention" });
    const result = await run(h);
    assert.deepEqual(h.calls, [`review:${targets[0].id}`, "start:publish"]);
    assert.deepEqual(ids(result.notStarted), [targets[1].id, targets[2].id]);
    assert.equal(result.failures.length, 1);
    assert.equal(result.stoppedReason, "途中で止まりました");
  });

  test(`${kind}: an unknown acceptance result stops the batch and keeps the exchange unknown for the existing recovery UI`, async () => {
    const h = harness(kind, { [targets[0].id]: "unknown" });
    const result = await run(h);
    assert.deepEqual(h.calls, [`review:${targets[0].id}`, "start:publish"]);
    assert.deepEqual(ids(result.notStarted), [targets[1].id, targets[2].id]);
    assert.match(result.failures[0].reason, /受付結果を確定できません/);
    assert.equal(h.context.exchange.getSnapshot().unknown, true);
  });

  test(`${kind}: aborting lets the running meeting finish and starts no other`, async () => {
    const h = harness(kind), abort = new AbortController();
    const result = await run(h, abort.signal, n => { if (n === 1) abort.abort(); });
    assert.deepEqual(h.calls, [`review:${targets[0].id}`, "start:publish"]);
    assert.deepEqual(ids(result.succeeded), [targets[0].id]);
    assert.deepEqual(ids(result.notStarted), [targets[1].id, targets[2].id]);
    assert.equal(result.stoppedReason, null);
    assert.equal(bulkNotStartedNote(result), "残り2件は、中止したため始めていません。");
  });

  test(`${kind}: a restart requirement after a deletion stops the rest`, async () => {
    const h = harness(kind, { [targets[0].id]: "restart" });
    const result = await run(h);
    assert.deepEqual(ids(result.succeeded), [targets[0].id]);
    assert.deepEqual(ids(result.notStarted), [targets[1].id, targets[2].id]);
    assert.match(result.stoppedReason ?? "", /再起動/);
  });
}

test("a batch advances on state notifications alone, so a hidden window's throttled timers cannot stall it", async t => {
  const h = harness("deletion");
  // 隠れた画面の setTimeout は 1 分に 1 回まで間引かれる。ここでは一度も呼ばれないことを確かめる。
  const timers = t.mock.method(globalThis, "setTimeout");
  const result = await run(h);
  assert.deepEqual(ids(result.succeeded), ids(targets));
  assert.equal(timers.mock.callCount(), 0);
  assert.equal(h.waiting(), 0, "a finished wait must stop listening");
});

test("a stopped batch explains why the rest did not start", () => {
  const result: BulkRunResult = { succeeded: [], failures: [], notStarted: [targets[0]], stoppedReason: "理由" };
  assert.equal(bulkNotStartedNote(result), "残り1件は、続けられない状態になったため始めていません。");
  assert.equal(bulkNotStartedNote({ ...result, notStarted: [] }), null);
});
