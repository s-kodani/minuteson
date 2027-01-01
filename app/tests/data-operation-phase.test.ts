import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dataPhaseLabel } from "../src/data-operation-state.ts";
const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("データ操作の制御の状態は、画面が比べる文字列のまま", () => {
  const declared = read("../../crates/mon-contracts/src/lib.rs").match(/wire_enum!\(DataOperationPhase \{([\s\S]*?)\}\);/u)![1];
  const phases = [...declared.matchAll(/=> "([^"]*)"/gu)].map(match => match[1]);
  assert.deepEqual(phases, ["idle", "choosing", "verifying", "publishing", "ready", "completed", "failed", "cancelling", "cancelled", "discarding", "attention"]);
  const accepted = read("../src/data-operation-state.ts").match(/\[("idle",[^\]]*)\]\.includes\(s\.phase\)/u)![1];
  for (const phase of phases) {
    assert.ok(accepted.includes(`"${phase}"`), `画面が受け付けない状態: ${phase}`);
    assert.notEqual(dataPhaseLabel(phase), phase, `表示名のない状態: ${phase}`);
  }
});
