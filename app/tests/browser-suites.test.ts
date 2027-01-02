import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readdirSync } from "node:fs";
import { browserSuites, fixtureReadiness, knownFailures } from "./browser-suites.mjs";

const suites = browserSuites as [name: string, fixture: string | null, source: string][];
const exists = (file: string) => existsSync(new URL(file, import.meta.url));

// 一覧に足し忘れた検査は、どこからも実行されず、壊れても気づけない。
test("every browser check is listed in the suites and every listed file exists", () => {
  const listed = new Set(suites.map(([, , source]) => source));
  const checks = readdirSync(new URL(".", import.meta.url)).filter(file => file.endsWith("-browser-check.js"));
  assert.deepEqual(checks.filter(file => !listed.has(file)), [], "browser-suites.mjs に載っていない検査があります");
  assert.deepEqual([...listed].filter(file => !checks.includes(file)), [], "browser-suites.mjs にある検査のファイルがありません");
  assert.deepEqual(suites.flatMap(([, fixture]) => fixture && !exists(fixture) ? [fixture] : []), []);
  assert.deepEqual(Object.keys(fixtureReadiness).filter(file => !exists(file)), []);
});

test("suite names are unique and known failures name a listed suite", () => {
  const names = suites.map(([name]) => name);
  assert.deepEqual(Object.keys(knownFailures).filter(name => !names.includes(name)), []);
  assert.deepEqual(names.filter((name, index) => names.indexOf(name) !== index), []);
});
