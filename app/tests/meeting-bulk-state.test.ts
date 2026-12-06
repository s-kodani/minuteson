import test from "node:test";
import assert from "node:assert/strict";
import { bulkSummary, selectAllVisible, type BulkRowInfo } from "../src/meeting-bulk-state.ts";

const rows: BulkRowInfo[] = [
  { id: "a", title: "A", hasAudio: true }, { id: "b", title: "B", hasAudio: true }, { id: "c", title: "C", hasAudio: false },
  { id: "d", title: "D", hasAudio: true }, { id: "e", title: "E", hasAudio: true },
];
const reasons: Record<string, string> = { d: "文字起こし中です。" };
const reason = (id: string) => reasons[id] ?? null;
const hasAudio = (id: string) => rows.find(row => row.id === id)!.hasAudio;
const all = new Set(rows.map(row => row.id));

test("blocked meetings are never chosen even if selected", () => {
  const summary = bulkSummary({ rows, visible: all, selected: new Set(["a", "d"]), reason, hasAudio });
  assert.deepEqual(summary.chosen.map(row => row.id), ["a"]);
});

test("audio-only is unavailable with a reason once an audio-less meeting is chosen", () => {
  const clean = bulkSummary({ rows, visible: all, selected: new Set(["a", "b"]), reason, hasAudio });
  assert.deepEqual(clean.audioTargets.map(row => row.id), ["a", "b"]);
  assert.equal(clean.audioReason, null);
  const mixed = bulkSummary({ rows, visible: all, selected: new Set(["a", "c"]), reason, hasAudio });
  assert.deepEqual(mixed.audioTargets, []);
  assert.equal(mixed.audioReason, "音声のない会議（1件）を選んでいるため、音声のみ削除は使えません。");
  assert.deepEqual(mixed.chosen.map(row => row.id), ["a", "c"]);
});

test("a selection hidden by a search stays in the targets, in list order, and is counted", () => {
  const summary = bulkSummary({ rows, visible: new Set(["a"]), selected: new Set(["e", "a", "b"]), reason, hasAudio });
  assert.deepEqual(summary.chosen.map(row => row.id), ["a", "b", "e"]);
  assert.equal(summary.hidden, 2);
});

test("select all affects only visible selectable meetings and leaves hidden choices alone", () => {
  const visible = new Set(["a", "b", "c", "d"]);
  const on = selectAllVisible(new Set(["e"]), rows, visible, reason, true);
  assert.deepEqual([...on].sort(), ["a", "b", "c", "e"]);
  const off = selectAllVisible(on, rows, visible, reason, false);
  assert.deepEqual([...off], ["e"]);
});
