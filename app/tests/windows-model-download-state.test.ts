import { modelLicenseSummaryFixture } from "./model-license-fixture.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  canonicalRecipe, downloadByteTotals, downloadDigest, assertDownloadReview,
  assertOfficialModelOptions, bundledWindowsSource,
} from "../src/model-download-state.ts";

const sha = "a".repeat(64);
function windowsRecipe(engine = "whisper.cpp") {
  return {
    schemaVersion: 4,
    manifest: { schemaVersion: 1, engine, engineVersion: "fixture", modelName: "Windows fixture", modelVersion: "1",
      quantization: null, licenseRef: "fixture only", target: "windows_x86_64",
      files: [
        { relativePath: "engine.exe", role: "executable", expectedSize: 10, expectedHash: sha },
        { relativePath: "engine.dll", role: "runtime_library", expectedSize: 20, expectedHash: sha },
        { relativePath: "model.bin", role: engine === "llama.cpp" ? "llm" : "asr", expectedSize: 30, expectedHash: sha },
      ] },
    sources: [
      { relativePath: "engine.exe", url: bundledWindowsSource, archive: { format: "tar", expectedSize: 100, expectedHash: sha, memberPath: "engine/engine.exe" } },
      { relativePath: "engine.dll", url: bundledWindowsSource, archive: { format: "tar", expectedSize: 100, expectedHash: sha, memberPath: "engine/engine.dll" } },
      { relativePath: "model.bin", url: "https://example.com/model.bin" },
    ],
  };
}

test("Windows bundle definitions retain native recipe digests and count the archive once without network bytes", async () => {
  for (const engine of ["whisper.cpp", "sherpa-onnx", "llama.cpp"]) {
    const recipe = canonicalRecipe(windowsRecipe(engine));
    assert.deepEqual(downloadByteTotals(recipe), { downloadBytes: 30, archiveBytes: 100, bundledBytes: 100 });
    const review = { ...recipe, recipeSchemaVersion: 4, ...downloadByteTotals(recipe),
      recipeHash: await downloadDigest(recipe), totalBytes: 60, publisherAuthenticity: "not_verified", installed: false, ready: false };
    delete (review as Record<string, unknown>).schemaVersion;
    const option = { licenseSummary: modelLicenseSummaryFixture, id: "windows-fixture", label: "Windows CPU", description: "fixture", definition: JSON.stringify(recipe), review,
      tokenLimits: engine === "llama.cpp" ? { maxInputTokens: 2048, maxOutputTokens: 512, maxContextTokens: 4096, tokenizer: "utf8_byte_bpe" } : null };
    for (const id of ["windows-fixture", "windows-version-v1.0"]) {
      assert.equal((await assertOfficialModelOptions([{ ...option, id }]))[0].id, id);
    }
    await assert.rejects(assertDownloadReview({ ...review, bundledBytes: 0 }));
    await assert.rejects(assertDownloadReview({ ...review, downloadBytes: 130 }));
    await assert.rejects(assertDownloadReview({ ...review, recipeHash: "b".repeat(64) }));
  }
});

test("versioned official IDs cannot be paths or ambiguous dot components", async () => {
  const recipe = canonicalRecipe(windowsRecipe());
  const option = { licenseSummary: modelLicenseSummaryFixture, id: "windows-version-v1.0", label: "Windows CPU", description: "fixture", definition: JSON.stringify(recipe),
    review: { ...recipe, recipeSchemaVersion: 4, ...downloadByteTotals(recipe), recipeHash: await downloadDigest(recipe), totalBytes: 60,
      publisherAuthenticity: "not_verified", installed: false, ready: false }, tokenLimits: null };
  for (const id of [".", "..", "../escape", "windows/model", "windows\\model", ".windows", "windows.", "windows..v1"]) {
    await assert.rejects(assertOfficialModelOptions([{ ...option, id }]), id);
  }
});

test("Windows bundled files still require the fixed URI, target, archive, safe member and native role", () => {
  for (const change of ["uri", "target", "raw", "member", "role", "hash"]) {
    const recipe = windowsRecipe();
    if (change === "uri") recipe.sources[0].url += "-other";
    if (change === "target") recipe.manifest.target = "macos_aarch64";
    if (change === "raw") delete recipe.sources[0].archive;
    if (change === "member") recipe.sources[0].archive!.memberPath = "../escape";
    if (change === "role") recipe.manifest.files[0].role = "asr";
    if (change === "hash") recipe.sources[0].archive!.expectedHash = "bad";
    assert.throws(() => canonicalRecipe(recipe), change);
  }
});

test("all Windows model choices from the native IPC pass the production frontend reader", {
  skip: !process.env.MON_WINDOWS_MODEL_OPTIONS && "requires the native Windows IPC fixture",
}, async () => {
  const native = JSON.parse(readFileSync(process.env.MON_WINDOWS_MODEL_OPTIONS!, "utf8"));
  const choices = await assertOfficialModelOptions(native);
  assert.equal(choices.length, 14);
  assert.deepEqual(choices.map(o => o.review.manifest.engine).reduce((counts, engine) => {
    counts[engine] = (counts[engine] ?? 0) + 1; return counts;
  }, {} as Record<string, number>), { "sherpa-onnx": 4, "llama.cpp": 6, "asr": 4 });
  const nemo = choices.find(option => option.id === "windows-nemo-speech-031-nemotron3-diar-q8-titanet-small");
  assert.ok(nemo);
  assert.equal(nemo.review.manifest.backend?.id, "nemo-speech-diarization");
  for (const option of choices.filter(option => option.review.manifest.engine === "asr")) {
    const backends: Record<string, string> = {
      "windows-sensevoice-small-2024-07-17-int8": "sherpa-onnx-sense-voice", "windows-haas-ja-v15-int8": "sherpa-onnx-nemo-transducer",
    };
    assert.equal(option.review.manifest.backend?.id, backends[option.id] ?? "sherpa-onnx-transducer");
  }
  const gemma = choices.find(option => option.id === "windows-llama-b11960-gemma4-e4b-it-q4km");
  assert.ok(gemma);
  assert.equal(gemma.review.manifest.engineVersion, "b12658");
  assert.equal(gemma.tokenLimits?.tokenizer, "gguf");
  const gemmaE2b = choices.find(option => option.id === "windows-llama-b11960-gemma4-e2b-it-q4km");
  assert.ok(gemmaE2b);
  assert.equal(gemmaE2b.review.manifest.engineVersion, "b12658");
  assert.equal(gemmaE2b.tokenLimits?.tokenizer, "gguf");
  const titanet = choices.find(option => option.id === "windows-sherpa-1138-pyannote3-int8-titanet-small");
  assert.ok(titanet);
  assert.equal(titanet.review.manifest.files.find(file => file.role === "speaker_embedding")?.expectedHash,
    "ad4a1802485d8b34c722d2a9d04249662f2ece5d28a7a039063ca22f515a789e");
  // Only packages that load native libraries (speaker diarization and the
  // transducer ASR) take them from the bundled archive. Whisper and llama.cpp
  // run in the resident workers, so their packages hold weights and notices only
  // and have no archive bytes to count.
  for (const choice of choices) {
    const engine = choice.review.manifest.engine;
    const libraries = choice.review.manifest.files.some(file => file.role === "runtime_library" || file.role === "executable");
    const bundled = choice.review.sources.some(source => source.url === bundledWindowsSource);
    assert.equal(libraries, engine === "sherpa-onnx" || engine === "asr", choice.id);
    assert.equal(bundled, libraries, choice.id);
    if (bundled) assert.ok(choice.review.bundledBytes! > 0, choice.id);
    else assert.equal(choice.review.bundledBytes, undefined, choice.id);
  }
});
