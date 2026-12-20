// 待機中の定期照会が同じ内容を返す間は購読者へ知らせず、変化は必ず知らせる。
// 知らせると画面全体が再描画されるため、状態の置き場ごとに確かめる。
import test from "node:test";
import assert from "node:assert/strict";
import { SnapshotResource } from "../src/snapshot-resource.ts";
import { ThemeController } from "../src/theme-state.ts";
import { CaptureTestClient } from "../src/capture-test-client.ts";
import { emptyOperations, mergeOperations } from "../src/recorder-operation-state.ts";
import { Admissions } from "../src/transcription-admission.ts";

const flush = () => new Promise(resolve => setTimeout(resolve, 0));

test("a recording snapshot poll notifies only when the content changes", async () => {
  let native = { revision: 1, phase: "idle" }, failure = false;
  const resource = new SnapshotResource<typeof native>({
    read: async () => { if (failure) throw Error("offline"); return { ...native }; },
    subscribe: async () => () => {},
    accept: (_, value) => value,
    intervalMs: 1000, schedule: () => () => {}, focus: () => () => {},
  });
  let notices = 0;
  const stop = resource.subscribe(() => notices++);
  await flush();
  const first = resource.getSnapshot(), seen = notices;
  await resource.refresh(); await resource.refresh();
  assert.equal(notices, seen); assert.equal(resource.getSnapshot(), first);
  // 同じ版でも内容が違えば取りこぼさない。
  native = { revision: 1, phase: "recording" }; await resource.refresh();
  assert.equal(notices, seen + 1); assert.equal(resource.getSnapshot().snapshot?.phase, "recording");
  failure = true; await resource.refresh();
  assert.equal(notices, seen + 2); assert.equal(resource.getSnapshot().connected, false);
  await resource.refresh(); assert.equal(notices, seen + 2);
  failure = false; await resource.refresh();
  assert.equal(notices, seen + 3); assert.equal(resource.getSnapshot().connected, true);
  stop();
});

test("a preference poll notifies only when the saved theme or its availability changes", async () => {
  let stored = { id: "ui_preferences", payload: { schemaVersion: 1, theme: "system", colorTheme: "monochrome" }, lockVersion: 0 }, failure = false;
  const controller = new ThemeController({ read: async () => { if (failure) throw Error("offline"); return structuredClone(stored); }, save: async () => stored });
  let notices = 0;
  controller.subscribe(() => notices++);
  await controller.refresh();
  const first = controller.getSnapshot(), seen = notices;
  await controller.refresh(); await controller.refresh();
  assert.equal(notices, seen); assert.equal(controller.getSnapshot(), first);
  stored = { ...stored, payload: { ...stored.payload, theme: "dark" }, lockVersion: 1 }; await controller.refresh();
  assert.ok(notices > seen); assert.equal(controller.getSnapshot().snapshot?.payload.theme, "dark");
  const changed = notices;
  failure = true; await controller.refresh();
  assert.ok(notices > changed); assert.equal(controller.getSnapshot().uncertain, true);
  failure = false; await controller.refresh();
  assert.equal(controller.getSnapshot().uncertain, false); assert.equal(controller.getSnapshot().error, "");
});

test("a capture test poll notifies only when the run or the connection changes", async () => {
  let native: unknown = null, failure = false;
  const unused = async () => { throw Error("unused"); };
  const client = new CaptureTestClient({
    read: async () => { if (failure) throw Error("offline"); return structuredClone(native); },
    start: unused, reconcileStart: unused, cancel: unused, discard: unused,
  });
  let notices = 0;
  client.subscribe(() => notices++);
  await client.poll();
  assert.equal(notices, 1); assert.equal(client.blocked(), false);
  await client.poll(); await client.poll();
  assert.equal(notices, 1);
  const run = (phase: string, revision: number) => ({ schemaVersion: 1, revision, runId: "8f0b3f3a-81cd-4e4c-89a1-0147d66396e9", phase, busy: phase === "recording",
    microphoneUid: "USB input", microphoneName: "USB input", captureScope: { mode: "system", application: null }, applicationName: null, cleanupPending: false, errorMessage: null, microphone: null, system: null });
  native = run("recording", 1); await client.poll();
  assert.equal(notices, 2); assert.equal(client.getSnapshot().snapshot?.phase, "recording");
  await client.poll(); assert.equal(notices, 2);
  native = run("cancelled", 2); await client.poll();
  assert.equal(notices, 3); assert.equal(client.getSnapshot().snapshot?.phase, "cancelled");
  failure = true; await assert.rejects(client.poll());
  assert.equal(notices, 4); assert.equal(client.blocked(), true);
  failure = false; await client.poll();
  assert.equal(notices, 5); assert.equal(client.blocked(), false);
});

test("repeated recorder operation notices keep the previous snapshot until a row changes", () => {
  const first = emptyOperations();
  assert.equal(mergeOperations(first, emptyOperations()), first);
  const failed = emptyOperations();
  failed.entries[0] = { source: "window_action", revision: 1, eventId: "window_action:1", message: "開けません", dismissed: false };
  const next = mergeOperations(first, failed);
  assert.notEqual(next, first); assert.equal(next.entries[0].message, "開けません");
  assert.equal(mergeOperations(next, structuredClone(failed)), next);
  // 遅れて届いた古い行では戻らず、参照も変わらない。
  assert.equal(mergeOperations(next, emptyOperations()), next);
});

test("a job list without a prepared operation does not republish admissions", () => {
  const admissions = new Admissions();
  let notices = 0;
  admissions.subscribe(() => notices++);
  admissions.observe([]);
  admissions.begin("meeting", "会議", "operation");
  const before = admissions.getSnapshot(), seen = notices;
  admissions.observe([{ meetingId: "other", kind: "transcription", operationId: "flow:operation:transcription" }]);
  assert.equal(notices, seen); assert.equal(admissions.getSnapshot(), before);
  admissions.observe([{ meetingId: "meeting", kind: "transcription", operationId: "flow:operation:transcription" }]);
  assert.equal(notices, seen + 1); assert.deepEqual(admissions.getSnapshot(), []);
});
