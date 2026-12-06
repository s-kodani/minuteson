import test from "node:test";
import assert from "node:assert/strict";
import { checkTagName, tagKey, tagLength } from "../src/meeting-tags-state.ts";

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
