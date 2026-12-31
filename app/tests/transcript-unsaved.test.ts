import test from "node:test";
import assert from "node:assert/strict";
import { hasUnsavedEdits, type OpenEdits, type UnsavedRule } from "../src/transcript-unsaved.ts";

const save = { dirty: false, saving: false, error: null };
const none: OpenEdits = { texts: {}, name: null, assignment: null, structure: null, adding: false };
const strict: UnsavedRule = { name: "open", saving: true, error: true };
const lenient: UnsavedRule = { name: "changed", saving: false, error: false };

test("unsaved edits: unsaved text, open inputs and dialogs count under every rule", () => {
  for (const rule of [strict, lenient]) {
    assert.equal(hasUnsavedEdits(save, none, rule), false);
    assert.equal(hasUnsavedEdits({ ...save, dirty: true }, none, rule), true);
    for (const edit of [{ texts: { u1: "" } }, { assignment: {} }, { structure: {} }, { adding: true }, { name: { value: "新", initial: "旧" } }]) {
      assert.equal(hasUnsavedEdits(save, { ...none, ...edit }, rule), true, JSON.stringify(edit));
    }
  }
});

test("unsaved edits: the rule decides an untouched name field, a save in flight and a save error", () => {
  const untouched = { ...none, name: { value: "旧", initial: "旧" } };
  assert.equal(hasUnsavedEdits(save, untouched, strict), true);
  assert.equal(hasUnsavedEdits(save, untouched, lenient), false);
  for (const state of [{ ...save, saving: true }, { ...save, error: "保存に失敗しました" }]) {
    assert.equal(hasUnsavedEdits(state, none, strict), true, JSON.stringify(state));
    assert.equal(hasUnsavedEdits(state, none, lenient), false, JSON.stringify(state));
  }
});
