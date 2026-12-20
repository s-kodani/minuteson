import test from "node:test";
import assert from "node:assert/strict";
import { keepSame, sameData, unchanged } from "../src/same-data.ts";

const listing = () => ({ items: [{ operationId: "a", state: "completed", errorCode: null as string | null }], deletingMeetingIds: ["m1"], writeBlocked: false, restartRequired: false, reason: null as string | null });

test("separately decoded replies with the same content keep the previous reference", () => {
  const previous = listing();
  assert.equal(keepSame(previous, listing()), previous);
  assert.equal(sameData({ a: 1, b: 2 }, { b: 2, a: 1 }), true);
  assert.equal(sameData(new Map([["a", { n: 1 }], ["b", { n: 2 }]]), new Map([["b", { n: 2 }], ["a", { n: 1 }]])), true);
  assert.equal(sameData(NaN, NaN), true);
});

test("every change is reported, including nested, added and removed values", () => {
  const changes: ((value: ReturnType<typeof listing>) => void)[] = [
    value => { value.writeBlocked = true; },
    value => { value.reason = "保存先を確認できません"; },
    value => { value.items[0].state = "failed"; },
    value => { value.items[0].errorCode = "denied"; },
    value => { value.items.push({ operationId: "b", state: "completed", errorCode: null }); },
    value => { value.items.pop(); },
    value => { value.deletingMeetingIds = ["m2"]; },
    value => { Object.assign(value, { extra: null }); },
    value => { delete (value as Partial<typeof value>).reason; },
  ];
  for (const change of changes) {
    const previous = listing(), next = listing();
    change(next);
    assert.equal(sameData(previous, next), false);
    assert.equal(keepSame(previous, next), next);
  }
});

test("shapes that look alike are still different", () => {
  for (const [a, b] of [
    [null, {}], [{}, null], [null, undefined], [0, "0"], [0, -0], [[], {}], [{}, []], [[1, 2], [2, 1]], [{ a: undefined }, {}], [{ a: undefined }, { b: undefined }],
    [new Map([["a", 1]]), new Map([["a", 2]])], [new Map([["a", undefined]]), new Map([["b", undefined]])], [new Map(), {}],
  ]) assert.equal(sameData(a, b), false, `${String(a)} / ${String(b)}`);
});

test("values that cannot be inspected are treated as changed unless they are the same reference", () => {
  class Owner { value = 1; }
  const owner = new Owner(), set = new Set([1]);
  assert.equal(sameData(owner, owner), true);
  assert.equal(sameData(owner, new Owner()), false);
  assert.equal(sameData(set, new Set([1])), false);
  assert.equal(sameData(new Date(0), new Date(1)), false);
  assert.equal(sameData(() => 1, () => 1), false);
});

test("a store patch is skipped only when every patched field is unchanged", () => {
  const current = { snapshot: { revision: 1 }, connected: true, error: "" };
  assert.equal(unchanged(current, { snapshot: { revision: 1 }, error: "" }), true);
  assert.equal(unchanged(current, {}), true);
  assert.equal(unchanged(current, { snapshot: { revision: 1 }, connected: false }), false);
  assert.equal(unchanged(current, { snapshot: { revision: 2 } }), false);
});
