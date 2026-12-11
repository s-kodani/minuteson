import { modelLicenseSummaryFixture } from "./model-license-fixture.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { canonicalRecipe, downloadByteTotals, downloadDigest, packageReviewHash, type OfficialModelOption } from "../src/model-download-state.ts";
import { canReuseOfficialModel, installedModelGroups, matchesOfficialModel, modelChoices, modelChoiceAction, modelDisplayName, runtimeUpdateChoices } from "../src/model-selection-state.ts";
import type { ModelPlacementEntry } from "../src/model-inspection-state.ts";
import type { ModelProfileView } from "../src/model-profile-state.ts";

const catalog = JSON.parse(readFileSync(new URL("../model-catalog/macos.json", import.meta.url), "utf8"));
const options: OfficialModelOption[] = await Promise.all(catalog.map(async (choice: any) => {
  const recipe = canonicalRecipe(choice.recipe);
  return { licenseSummary: modelLicenseSummaryFixture, ...choice, definition: JSON.stringify(recipe), review: { ...recipe, recipeSchemaVersion: recipe.schemaVersion,
    recipeHash: await downloadDigest(recipe), packageReviewHash: await packageReviewHash(recipe.manifest), ...downloadByteTotals(recipe), totalBytes: recipe.manifest.files.reduce((n, f) => n + f.expectedSize, 0),
    installed: false, ready: false, publisherAuthenticity: "not_verified" } };
}));
const qwen = options.find(option => option.id === "llama-b11533-qwen3-4b-q4km")!;

test("startup runtime guidance includes unused installed models but excludes absent and unchanged packages", () => {
  const changed = options.filter(option => ["whisper.cpp", "sherpa-onnx", "llama.cpp"].includes(option.review.manifest.engine));
  const installed = changed.map(option => ({ ...entry(option, option.id), reviewHash: "f".repeat(64), download: { operationId: "33333333-3333-4333-8333-333333333333", recipeHash: "e".repeat(64) } }));
  assert.equal(runtimeUpdateChoices(installed, options, []).length, changed.length);
  assert.equal(runtimeUpdateChoices([], options, []).length, 0);
  assert.equal(runtimeUpdateChoices(options.map(option => entry(option, option.id)), options, []).length, 0);
  assert.equal(runtimeUpdateChoices(installed.map(e => ({ ...e, bodyRemoved: true })), options, []).length, 0);
});
function entry(option = qwen, packageId = "installed"): ModelPlacementEntry {
  const manifest = option.review.manifest;
  return { packageId, engine: manifest.engine, engineVersion: manifest.engineVersion, modelName: manifest.modelName,
    modelVersion: manifest.modelVersion, quantization: manifest.quantization, totalBytes: option.review.totalBytes, backendId: manifest.backend?.id,
    placementRecorded: true, ready: false, sourceType: "download", reviewHash: option.review.packageReviewHash,
    download: { operationId: "33333333-3333-4333-8333-333333333333", recipeHash: option.review.recipeHash },
    modelFiles: manifest.files.filter(file => !["executable", "runtime_library", "notice"].includes(file.role))
      .map(file => ({ role: file.role, size: file.expectedSize, sha256: file.expectedHash })) };
}
function profile(packageId: string): ModelProfileView[] {
  return [{ name: "standard", id: "profile", profileVersion: 1, configurationComplete: false,
    components: [{ roles: ["llm"], packageId, modelName: "old stored name", modelVersion: "version", engine: "llama.cpp",
      checkOperationId: "check", settingsMatch: true, compatibilityCurrent: true }] }];
}
test("downloaded choice retains its value and exact label without a second installed option", () => {
  const before = modelChoices("llama.cpp", [], options, []);
  const installed = entry();
  const after = modelChoices("llama.cpp", [installed], options, profile(installed.packageId));
  assert.deepEqual(after.map(c => [c.value, c.label]), before.map(c => [c.value, c.label]));
  assert.equal(after.find(choice => choice.option === qwen)?.entry, installed);
  assert.equal(modelDisplayName(installed, options), qwen.label);
  assert.equal(installed.modelName, "Qwen3-4B");
});
test("older transport recipes reuse exact package bytes and display the catalog name", () => {
  const installed = entry(); installed.download!.recipeHash = "b".repeat(64);
  assert.equal(matchesOfficialModel(installed, qwen), true);
  assert.equal(modelChoices("llama.cpp", [installed], options, []).find(choice => choice.option === qwen)?.entry, installed);
  assert.equal(modelDisplayName(installed, options), qwen.label);
});

test("a minutes model installed with the programs of an earlier version is updated, keeping its identity", async () => {
  const option = options.find(o => o.review.manifest.engine === "llama.cpp")!;
  assert.ok(!option.review.manifest.files.some(file => ["executable", "runtime_library"].includes(file.role)));
  const earlier = structuredClone(option);
  earlier.review.manifest.files.unshift({ relativePath: "llama-completion", role: "executable", expectedSize: 100, expectedHash: "f".repeat(64) });
  earlier.review.packageReviewHash = await packageReviewHash(earlier.review.manifest);
  const { installed, used, profiles } = checkedSelection(earlier);
  assert.equal(matchesOfficialModel(installed, option), true);
  assert.equal(canReuseOfficialModel(installed, option), false);
  const choice = modelChoices(installed.engine, [installed], [option], profiles)[0];
  assert.equal(choice.entry, undefined); assert.equal(modelChoiceAction(choice, [installed], used), "update_runtime");
});
test("Whisper keeps its model name but prepares the current engine instead of reusing a CPU-only recipe", () => {
  const option = structuredClone(qwen);
  option.review.manifest.engine = "whisper.cpp";
  for (const file of option.review.manifest.files) if (file.role === "llm") file.role = "asr";
  const current = entry(option, "metal"), old = entry(option, "cpu");
  old.download!.recipeHash = "b".repeat(64);
  old.reviewHash = "c".repeat(64);
  assert.equal(matchesOfficialModel(old, option), true);
  assert.equal(canReuseOfficialModel(old, option), false);
  assert.equal(canReuseOfficialModel(current, option), true);
  const oldOnly = modelChoices("whisper.cpp", [old], [option], []);
  assert.equal(oldOnly.length, 1);
  assert.equal(oldOnly[0].entry, undefined);
  assert.deepEqual(oldOnly[0].packageIds, [old.packageId]);
  const upgraded = modelChoices("whisper.cpp", [old, current], [option], []);
  assert.equal(upgraded[0].entry, current);
  assert.equal(modelDisplayName(old, [option]), option.label);
});
test("duplicate packages collapse and preserve the package currently selected by the profile", () => {
  const current = entry(qwen, "current"), newer = entry(qwen, "newer");
  const choices = modelChoices("llama.cpp", [newer, current], options, profile("current"));
  assert.equal(choices.length, 5);
  assert.equal(choices.find(choice => choice.option === qwen)?.entry?.packageId, "current");
  assert.deepEqual(choices.find(choice => choice.option === qwen)?.packageIds, ["newer", "current"]);
  assert.equal(installedModelGroups([newer, current], profile("current")).length, 1);
  assert.equal(installedModelGroups([newer, current], profile("current"))[0].entry.packageId, "current");
});
test("all model families, sizes and quantizations remain independent even if stored names are identical", () => {
  const llms = options.filter(o => o.review.manifest.engine === "llama.cpp");
  const installed = llms.map(o => entry(o, o.id));
  installed.forEach(item => { item.modelName = "same-name"; });
  const choices = modelChoices("llama.cpp", installed, options, []);
  assert.deepEqual(choices.map(c => c.entry?.packageId), llms.map(o => o.id));
  assert.deepEqual(choices.map(c => c.label), llms.map(o => o.label));
});
test("removed and unfinished packages do not hide the official download choice", () => {
  for (const patch of [{ bodyRemoved: true }, { placementRecorded: false }]) {
    const choices = modelChoices("llama.cpp", [{ ...entry(), ...patch }], options, []);
    assert.equal(choices.find(choice => choice.option === qwen)?.entry, undefined);
    assert.equal(choices.length, 5);
  }
});
test("matching bytes never make an unchecked manual executable reusable", () => {
  const manual = { ...entry(), sourceType: "manual_import" as const, download: null };
  const choices = modelChoices("llama.cpp", [manual], options, []);
  assert.equal(choices.length, 5);
  assert.equal(choices.find(choice => choice.option === qwen)?.entry, undefined);
});
test("unknown imported model keeps its own name and quantization", () => {
  const other = { ...entry(), modelFiles: [{ role: "llm", size: 10, sha256: "f".repeat(64) }], modelName: "Local model", download: null, sourceType: "manual_import" as const };
  assert.equal(modelDisplayName(other, options), "Local model · Q4_K_M");
  assert.equal(modelChoices("llama.cpp", [other], options, []).length, 6);
});

test("Sherpa keeps model identity but reacquires the package with the voice C API", () => {
  const option = options.find(o => o.review.manifest.engine === "sherpa-onnx")!;
  const current = entry(option, "with-c-api"), old = entry(option, "without-c-api");
  old.download!.recipeHash = "0996bb77a0fab2f604c97af2bde017cebe813e83529228be92778c4befd4a7c8";
  old.reviewHash = "c".repeat(64);
  assert.equal(matchesOfficialModel(old, option), true);
  assert.equal(canReuseOfficialModel(old, option), false);
  assert.equal(canReuseOfficialModel(current, option), true);
  const olderOnly = modelChoices("sherpa-onnx", [old], [option], profile(old.packageId));
  assert.equal(olderOnly[0].entry, undefined);
  assert.deepEqual(olderOnly[0].packageIds, [old.packageId]);
  assert.equal(modelChoices("sherpa-onnx", [old, current], [option], [])[0].entry, current);
  for (const choice of options.filter(o => o.review.manifest.engine === "sherpa-onnx" && !o.review.manifest.backend)) {
    const runtimes = choice.review.manifest.files.filter(f => f.role === "runtime_library");
    assert.equal(runtimes.length, 2);
    assert.deepEqual(runtimes.find(f => f.relativePath === "lib/libsherpa-onnx-c-api.dylib"), {
      relativePath:"lib/libsherpa-onnx-c-api.dylib",role:"runtime_library",expectedSize:2_999_920,
      expectedHash:"ae729669633008692c670d4e4c942db7ea5bdc38abc2f479516062d48849e9d1",
    });
  }
});

test("Mac and Windows reuse complete speech packages across transport-only changes", async () => {
  for (const target of ["macos_aarch64", "windows_x86_64"] as const) {
    for (const engine of ["whisper.cpp", "sherpa-onnx", "asr"] as const) {
      // The Nemotron package is the one with an executable (the library it loads).
      const option = structuredClone(options.find(o => o.review.manifest.files.some(f => f.role === "executable"))!);
      option.review.manifest.target = target; option.review.manifest.engine = engine;
      if (engine === "asr") option.review.manifest.backend = { id: "sherpa-onnx-transducer", files: { model: "models/segmentation.onnx" } };
      option.review.packageReviewHash = await packageReviewHash(option.review.manifest);
      const installed = entry(option, "unchanged"); installed.backendId = option.review.manifest.backend?.id;
      installed.download!.recipeHash = "b".repeat(64);
      for (const state of ["failed", "succeeded"] as const) {
        installed.compatibility = { operationId: "check", packageId: installed.packageId, reviewHash: installed.reviewHash, adapterRevision: 1, state, errorMessage: state === "failed" ? "previous failure" : null };
        assert.equal(canReuseOfficialModel(installed, option), true);
        const choice = modelChoices(engine, [installed], [option], [])[0];
        assert.equal(choice.entry, installed); assert.equal(modelChoiceAction(choice, [installed]), "use");
      }
      for (const role of ["executable", "runtime_library", "notice", "segmentation", "speaker_embedding"]) {
        const changed = structuredClone(option);
        const file = changed.review.manifest.files.find(f => f.role === role)!;
        assert.ok(file, role); file.expectedHash = "f".repeat(64);
        changed.review.packageReviewHash = await packageReviewHash(changed.review.manifest);
        assert.equal(canReuseOfficialModel(installed, changed), false, `${target}/${engine}/${role}`);
      }
      const manual = { ...installed, sourceType: "manual_import" as const, download: null };
      assert.equal(canReuseOfficialModel(manual, option), false);
    }
  }
});

test("group totals exclude deleted copies and keep full and int8 models separate", () => {
  const variants = options.filter(o => o.review.manifest.engine === "sherpa-onnx");
  const copies = [entry(variants[0], "first"), entry(variants[0], "second"), entry(variants[1], "int8")];
  const groups = installedModelGroups(copies, []);
  assert.equal(groups.length, 2); assert.equal(groups[0].entries.length, 2);
  assert.equal(groups[0].totalBytes, copies[0].totalBytes * 2);
  const after = installedModelGroups([{ ...copies[0], bodyRemoved: true }, ...copies.slice(1)], []);
  assert.equal(after.length, 2); assert.equal(after[0].key, groups[0].key); assert.equal(after[0].totalBytes, copies[1].totalBytes);
});

function checkedSelection(option: OfficialModelOption) {
  const installed = entry(option, "11111111-1111-4111-8111-111111111111");
  const operationId = "22222222-2222-4222-8222-222222222222";
  installed.download!.recipeHash = "b".repeat(64);
  installed.compatibility = { operationId, packageId: installed.packageId, reviewHash: installed.reviewHash,
    adapterRevision: 1, state: "succeeded", errorMessage: null };
  const used = { roles: ["asr"], packageId: installed.packageId, modelName: installed.modelName, modelVersion: installed.modelVersion,
    engine: installed.engine as "whisper.cpp" | "sherpa-onnx" | "llama.cpp", checkOperationId: operationId, settingsMatch: true, compatibilityCurrent: true };
  const profiles: ModelProfileView[] = [{ name: "standard", id: "33333333-3333-4333-8333-333333333333", profileVersion: 1,
    configurationComplete: false, components: [used] }];
  return { installed, used, profiles };
}
function whisperWithVad(): OfficialModelOption {
  const option = structuredClone(qwen);
  option.review.manifest.engine = "whisper.cpp";
  for (const file of option.review.manifest.files) if (file.role === "llm") file.role = "asr";
  option.review.manifest.files.push({ relativePath: "models/vad.bin", role: "vad", expectedSize: 123, expectedHash: "e".repeat(64) });
  return option;
}

test("rebuilding a shared runtime archive does not turn applied checked models into downloads or VAD upgrades", () => {
  for (const option of [whisperWithVad(), options.find(o => o.review.manifest.engine === "sherpa-onnx")!, qwen]) {
    const { installed, used, profiles } = checkedSelection(option);
    const choice = modelChoices(installed.engine, [installed], [option], profiles)[0];
    assert.equal(modelChoiceAction(choice, [installed], used), "in_use");
    assert.equal(choice.entry, installed, "unchanged installed package must be reusable after archive metadata changes");
  }
});

test("an installed VAD with changed transport metadata offers runtime preparation, never a nonexistent missing VAD", () => {
  const option = whisperWithVad(), { installed } = checkedSelection(option);
  installed.reviewHash = "c".repeat(64); // An actual runtime update is required.
  const choice = modelChoices(installed.engine, [installed], [option], [])[0];
  assert.equal(modelChoiceAction(choice, [installed]), "update_runtime");
  installed.modelFiles = installed.modelFiles!.filter(file => file.role !== "vad");
  assert.equal(modelChoiceAction(choice, [installed]), "add_vad");
  installed.modelFiles.push({ role: "vad", size: 123, sha256: "f".repeat(64) });
  assert.equal(modelChoiceAction(choice, [installed]), "add_vad", "different VAD bytes cannot satisfy the required model");
});

test("applied state requires matching settings, current exact compatibility evidence and available complete model files", () => {
  const option = whisperWithVad(), { installed, used, profiles } = checkedSelection(option);
  const choice = modelChoices(installed.engine, [installed], [option], profiles)[0];
  for (const patch of [{ settingsMatch: false }, { compatibilityCurrent: false }, { checkOperationId: "44444444-4444-4444-8444-444444444444" }]) {
    assert.notEqual(modelChoiceAction(choice, [installed], { ...used, ...patch }), "in_use");
  }
  assert.notEqual(modelChoiceAction(choice, [{ ...installed, compatibility: null }], used), "in_use");
  assert.equal(modelChoiceAction(choice, [{ ...installed, bodyRemoved: true }], used), "download");
  assert.equal(modelChoiceAction(choice, [{ ...installed, placementRecorded: false }], used), "download");
  const withoutVad = { ...installed, modelFiles: installed.modelFiles!.filter(file => file.role !== "vad") };
  assert.equal(modelChoiceAction(choice, [withoutVad], used), "add_vad");
});

test("another selected model and an unapplied current package retain their own actions", () => {
  const option = whisperWithVad(), { installed, used, profiles } = checkedSelection(option);
  const current = { ...installed, download: { ...installed.download!, recipeHash: option.review.recipeHash } };
  const choice = modelChoices(current.engine, [current], [option], profiles)[0];
  assert.equal(modelChoiceAction(choice, [current], { ...used, packageId: "55555555-5555-4555-8555-555555555555" }), "use");
  const other = structuredClone(option); other.id = "other-model"; other.review.recipeHash = "f".repeat(64);
  other.review.manifest.files.find(file => file.role === "asr")!.expectedHash = "c".repeat(64);
  const different = modelChoices(installed.engine, [installed], [other], profiles).find(c => c.value === "official:other-model");
  assert.equal(modelChoiceAction(different, [installed], used), "download");
});
