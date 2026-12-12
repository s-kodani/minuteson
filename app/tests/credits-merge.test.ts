import test from "node:test";
import assert from "node:assert/strict";
import { mergeCredits, type Credit } from "../src/credits-merge.ts";

const credit=(name:string,version:string,license="MIT",sources:string[]=[`https://example.test/${name}`]):Credit=>({name,version,license,sources});

test("technologies join the dependency list in name order", () => {
  const merged=mergeCredits([credit("zeta","1"),credit("alpha","1")],[credit("llama.cpp","b1"),credit("sherpa-onnx","1.2")]);
  assert.deepEqual(merged.map(entry=>entry.name),["alpha","llama.cpp","sherpa-onnx","zeta"]);
});

test("the same name and version collapse into one entry that keeps the dependency and gains missing sources", () => {
  const dependency=credit("react","19.0.0","MIT",["npm:react@19.0.0"]);
  const technology=credit("react","19.0.0","MIT",["npm:react@19.0.0","https://react.dev"]);
  const merged=mergeCredits([dependency,credit("react","18.0.0")],[technology]);
  assert.deepEqual(merged.map(entry=>`${entry.name}@${entry.version}`),["react@18.0.0","react@19.0.0"]);
  assert.deepEqual(merged[1].sources,["npm:react@19.0.0","https://react.dev"]);
  assert.deepEqual(dependency.sources,["npm:react@19.0.0"],"inputs stay unchanged");
});

test("order follows byte order like the backend: uppercase first, then version for the same name", () => {
  const merged=mergeCredits([credit("b","2"),credit("b","10"),credit("a","1")],[credit("B","1")]);
  assert.deepEqual(merged.map(entry=>`${entry.name}@${entry.version}`),["B@1","a@1","b@10","b@2"]);
});

test("same name with another version stays separate", () => {
  assert.equal(mergeCredits([credit("x","1")],[credit("x","2")]).length,2);
});
