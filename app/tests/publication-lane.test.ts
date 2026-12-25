import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createPublicationLane } from "../src/publication-lane.ts";

/** 終わらせる時機を選べる処理。呼ばれた順は `calls` に残る。 */
function gated() {
  const calls: string[] = [], releases: (() => void)[] = [];
  const task = (name: string) => () => {
    calls.push(name);
    return new Promise<void>(resolve => releases.push(resolve));
  };
  const release = async () => { releases.shift()?.(); await new Promise<void>(resolve => setImmediate(resolve)); };
  return { calls, task, release };
}

test("a signal that arrives during a read causes one more read after it, not a dropped signal", async () => {
  const work = gated(), lane = createPublicationLane(work.task("read"));
  const first = lane.refresh();
  void lane.refresh();
  void lane.refresh();
  assert.deepEqual(work.calls, ["read"], "reads must not overlap");
  await work.release();
  assert.deepEqual(work.calls, ["read", "read"], "several signals collapse into one more read");
  await work.release();
  await first;
  assert.deepEqual(work.calls, ["read", "read"]);
});
test("a signal that arrives during an explicit publication is read when it finishes", async () => {
  const work = gated(), lane = createPublicationLane(work.task("read"));
  const explicit = lane.exclusive(work.task("replace"));
  void lane.refresh();
  assert.deepEqual(work.calls, ["replace"]);
  await work.release();
  assert.deepEqual(work.calls, ["replace", "read"]);
  await work.release();
  await explicit;
});
test("an explicit publication does not start on top of a running one and adds no read of its own", async () => {
  const work = gated(), lane = createPublicationLane(work.task("read"));
  const first = lane.refresh();
  await lane.exclusive(work.task("replace"));
  await work.release();
  await first;
  assert.deepEqual(work.calls, ["read"]);
});
test("a failed read does not leave the lane closed", async () => {
  let reads = 0;
  const lane = createPublicationLane(async () => { if (++reads === 1) throw Error("read failed"); });
  await assert.rejects(lane.refresh(), /read failed/);
  await lane.refresh();
  assert.equal(reads, 2);
});
test("the background publication reads again when the screen stops being locked", () => {
  const source = readFileSync(new URL("../src/analysis-publication.ts", import.meta.url), "utf8");
  assert.match(source, /createPublicationLane\(async \(\) => \{ await read\(\); settle\(\); \}\)/);
  assert.match(source, /const released = wasLocked\.current && !locked;/);
  assert.match(source, /if \(released\) void wake\.current\(\);/);
});
