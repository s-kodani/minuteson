// React は再描画しない setState もキューに積み、次の描画まで保持する。
// 定期照会の経路では、内容が変わらない限り React の setter を呼ばないことを確かめる。
import test from "node:test";
import assert from "node:assert/strict";
import { stableSetter } from "../src/stable-state.ts";

const recorded = <T>(initial: T) => {
  const published: T[] = [];
  return { published, set: stableSetter(initial, value => published.push(value)) };
};

test("the React setter is not called while the content stays the same", () => {
  const primitive = recorded("");
  primitive.set(""); primitive.set(previous => previous);
  assert.deepEqual(primitive.published, []);
  const object = recorded({ rows: [{ id: "a", state: "running" }] });
  for (let poll = 0; poll < 3; poll++) {
    object.set({ rows: [{ id: "a", state: "running" }] });
    object.set(previous => ({ rows: previous.rows.map(row => ({ ...row })) }));
  }
  assert.deepEqual(object.published, []);
});

test("every change is published, also back to an earlier value before a render", () => {
  const flag = recorded(false);
  flag.set(true); flag.set(true); flag.set(false); flag.set(false);
  assert.deepEqual(flag.published, [true, false]);
  const nullable = recorded<{ revision: number; name: string } | null>(null);
  nullable.set({ revision: 1, name: "a" }); nullable.set({ revision: 1, name: "b" }); nullable.set(null);
  assert.deepEqual(nullable.published, [{ revision: 1, name: "a" }, { revision: 1, name: "b" }, null]);
});

test("updater functions receive the latest requested value, not the last rendered one", () => {
  const count = recorded(1);
  count.set(value => value + 1); count.set(value => value + 1); count.set(value => value);
  assert.deepEqual(count.published, [2, 3]);
  const map = recorded(new Map<string, number>());
  map.set(previous => new Map(previous).set("job", 1));
  map.set(previous => new Map(previous).set("job", 1));
  map.set(previous => new Map(previous).set("job", 2));
  assert.deepEqual(map.published.map(value => value.get("job")), [1, 2]);
});
