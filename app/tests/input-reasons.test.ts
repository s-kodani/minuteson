import test from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {inputReasons} from "../src/recording-input-state.ts";

test("the screen accepts exactly the shared interruption reasons",()=>{
  const shared=JSON.parse(readFileSync(new URL("../../crates/mon-recording/input-reasons.json",import.meta.url),"utf8")) as Record<"microphone"|"system",string[]>;
  for(const input of ["microphone","system"] as const) assert.deepEqual([...inputReasons[input]].sort(),[...shared[input]].sort(),input);
});
