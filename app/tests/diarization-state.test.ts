import test from "node:test";
import assert from "node:assert/strict";
import { diarizationBackend, diarizationInstalled, type DiarizationEngine } from "../src/diarization-state.ts";

const engine: DiarizationEngine = { executablePath: "", segmentationModelPath: "", embeddingModelPath: "", runtimeLibraryPaths: [], threads: 4, clusterThresholdMilli: 500, windowShiftMilli: 100, minDurationOnMs: 0, minDurationOffMs: 0 };
const backends = [
  { id: "sherpa-onnx", maxRequestedSpeakers: 50, maxDetectedSpeakers: 100, usesClusterThreshold: true },
  { id: "nemo-speech-diarization", maxRequestedSpeakers: null, maxDetectedSpeakers: 8, usesClusterThreshold: false },
];

test("saved settings without a backend use sherpa-onnx and others use the backend they name", () => {
  assert.equal(diarizationBackend(backends, engine).maxRequestedSpeakers, 50);
  const nemo = diarizationBackend(backends, { ...engine, backend: "nemo-speech-diarization" });
  assert.equal(nemo.maxRequestedSpeakers, null);
  assert.equal(nemo.usesClusterThreshold, false);
});
test("an unknown backend or a malformed definition is never guessed", () => {
  assert.throws(() => diarizationBackend(backends, { ...engine, backend: "unknown" }));
  assert.throws(() => diarizationBackend(undefined, engine));
  assert.throws(() => diarizationBackend([{ ...backends[0], maxRequestedSpeakers: 0 }], engine));
  assert.throws(() => diarizationBackend([{ id: "sherpa-onnx", maxRequestedSpeakers: 50 }], engine));
});
test("a diarization model is installed when both weights are chosen, with or without a program", () => {
  const weights = { ...engine, segmentationModelPath: "/models/segmentation.onnx", embeddingModelPath: "/models/embedding.onnx" };
  assert.ok(diarizationInstalled(weights));
  assert.ok(diarizationInstalled({ ...weights, executablePath: "/models/bin/engine" }));
  assert.equal(diarizationInstalled(engine), false);
  assert.equal(diarizationInstalled({ ...weights, embeddingModelPath: "" }), false);
});
