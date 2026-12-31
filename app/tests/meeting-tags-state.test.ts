import test from "node:test";
import assert from "node:assert/strict";
import { checkTagName, compareTagNames, removeMeetingTag, sortSnapshot, tagKey, tagLength } from "../src/meeting-tags-state.ts";

const registry = [{ name: "QBR", count: 2 }, { name: "定例", count: 1 }];

test("tag names are trimmed and counted in code points", () => {
  assert.equal(tagLength("　定例 "), 2);
  assert.equal(tagLength("😀".repeat(20)), 20);
  assert.equal(checkTagName("あ".repeat(20), [], []).ok, true);
  assert.deepEqual(checkTagName("あ".repeat(21), [], []), { ok: false, message: "タグ名は20文字以内で入力してください。" });
  assert.deepEqual(checkTagName("  　", [], []), { ok: false, message: "タグ名を入力してください。" });
});

test("names that differ only in width or case are the same tag and keep the existing spelling", () => {
  assert.equal(tagKey("ＱＢＲ"), tagKey("qbr"));
  assert.equal(tagKey("ﾃｽﾄ"), tagKey("テスト"));
  assert.deepEqual(checkTagName("ｑｂｒ", registry, []), { ok: true, name: "QBR", existing: true });
  assert.deepEqual(checkTagName("新しい", registry, []), { ok: true, name: "新しい", existing: false });
});

test("a tag already on the meeting is explained instead of attached twice", () => {
  assert.deepEqual(checkTagName("ｑｂｒ", registry, ["QBR"]), { ok: false, message: "「QBR」はすでに付いています。" });
});

test("tags are ordered like a Japanese dictionary: hiragana and katakana are the same sound and letter case is ignored", () => {
  const order = (names: string[]) => [...names].sort(compareTagNames);
  assert.deepEqual(order(["ば", "あ", "か", "い"]), ["あ", "い", "か", "ば"]);
  assert.deepEqual(order(["かき", "アイ", "あお", "カ"]), ["アイ", "あお", "カ", "かき"]);
  assert.deepEqual(order(["さ", "ア", "い", "カ"]), ["ア", "い", "カ", "さ"]);
  assert.deepEqual(order(["abd", "ABC", "abb", "Abc"]), ["abb", "ABC", "Abc", "abd"]);
  assert.deepEqual(order(["漢字", "かな", "Zeta"]), ["Zeta", "かな", "漢字"]);
});

test("equal sounds keep a stable order whatever the input order", () => {
  assert.deepEqual(["ア", "あ", "ｱ"].sort(compareTagNames), ["ｱ", "あ", "ア"].sort(compareTagNames));
  assert.deepEqual(["B", "b", "a"].sort(compareTagNames), ["b", "a", "B"].sort(compareTagNames));
  assert.equal(compareTagNames("あ", "ア"), -compareTagNames("ア", "あ"));
});

test("a snapshot from the backend is reordered for both the list and the picker", () => {
  const sorted = sortSnapshot({
    byMeeting: { m1: ["定例", "ヒアリング", "QBR", "あいさつ"] },
    registry: [{ name: "定例", count: 1 }, { name: "ヒアリング", count: 1 }, { name: "qbr", count: 2 }, { name: "あいさつ", count: 3 }],
  });
  assert.deepEqual(sorted.byMeeting.m1, ["QBR", "あいさつ", "ヒアリング", "定例"]);
  assert.deepEqual(sorted.registry.map(tag => tag.name), ["qbr", "あいさつ", "ヒアリング", "定例"]);
  assert.equal(sorted.registry[0].count, 2);
});

test("tag changes are sent one at a time so an older list cannot replace a newer one", async () => {
  const sent: string[] = [], replies: (() => void)[] = [];
  Object.defineProperty(globalThis, "window", { configurable: true, value: { __TAURI_INTERNALS__: { invoke: (_command: string, args: { name: string }) => {
    sent.push(args.name);
    return new Promise(resolve => replies.push(() => resolve({ byMeeting: {}, registry: [] })));
  } } } });
  Object.defineProperty(globalThis, "isTauri", { configurable: true, value: true });
  const first = removeMeetingTag("meeting", "定例"), second = removeMeetingTag("meeting", "開発");
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(sent, ["定例"]);
  replies[0]();
  assert.deepEqual(await first, { ok: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(sent, ["定例", "開発"]);
  replies[1]();
  assert.deepEqual(await second, { ok: true });
});
