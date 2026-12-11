import test from "node:test";
import assert from "node:assert/strict";
import { placementLabel, modelBodyAvailable, assertPlacementReceipt, assertCompatibilitySummary, type ModelCompatibilitySummary, type ModelPlacementReceipt, type ModelPlacementEntry } from "../src/model-inspection-state.ts";
import { canReviewApplication } from "../src/model-profile-state.ts";

test("placement is not readiness and its response must bind operation and reviewed bytes", () => {
  const receipt: ModelPlacementReceipt = { packageId: "operation", reviewHash: "review", totalBytes: 100, placementRecorded: true, engineCompatibility: "not_verified", ready: false };
  assert.doesNotThrow(() => assertPlacementReceipt(receipt, "operation", "review"));
  for (const patch of [{ packageId: "other" }, { reviewHash: "changed" }, { placementRecorded: false }, { ready: true }, { engineCompatibility: "verified" }]) {
    assert.throws(() => assertPlacementReceipt({ ...receipt, ...patch } as unknown as ModelPlacementReceipt, "operation", "review"));
  }
  assert.equal(placementLabel(receipt), "動作確認待ち");
  assert.equal(placementLabel({ placementRecorded: false, ready: false }), "準備が完了していません");
  assert.throws(() => placementLabel({ placementRecorded: true, ready: true } as never));
});
const entry: ModelPlacementEntry = { packageId: "11111111-1111-4111-8111-111111111111", modelName: "fixture", modelVersion: "1", engine: "llama.cpp", engineVersion: "declared only", totalBytes: 100, placementRecorded: true, ready: false, reviewHash: "a".repeat(64) };
const summary: ModelCompatibilitySummary = { operationId: "22222222-2222-4222-8222-222222222222", packageId: entry.packageId, reviewHash: entry.reviewHash, adapterRevision: 1, state: "succeeded", errorMessage: null };
test("deleted model bodies preserve history labels but cannot be applied or rebound", () => {
  const removed = { ...entry, bodyRemoved: true, compatibility: summary };
  assert.equal(placementLabel(removed), "モデル本体は削除済み");
  assert.equal(modelBodyAvailable(removed), false);
  assert.equal(canReviewApplication(removed), false);
  assert.equal(canReviewApplication({ ...removed, bodyRemoved: false }), true);
  assert.equal(placementLabel({ ...entry, bodyRemoved: true, compatibility: null }), "モデル本体は削除済み");
  assert.throws(() => placementLabel({ ...removed, compatibility: { ...summary, packageId: "different" } }));
});
test("model body availability accepts old catalogs but rejects nonboolean deletion flags", () => {
  assert.equal(modelBodyAvailable({}), true);
  assert.equal(modelBodyAvailable({ bodyRemoved: false }), true);
  for (const flag of [null, "false", 0, 1, {}]) {
    assert.throws(() => placementLabel({ ...entry, bodyRemoved: flag } as never));
    assert.throws(() => canReviewApplication({ ...entry, bodyRemoved: flag, compatibility: summary } as never));
  }
});
test("a fixed CPU smoke result remains unapplied and all interrupted states require explicit action", () => {
  assert.equal(placementLabel({ ...entry, compatibility: summary }), "動作確認済み");
  const labels = {
    preparing: "動作確認中",
    failed: "動作確認に失敗しました",
    cancelled: "動作確認を取り消しました。もう一度確認してください",
    interrupted: "動作確認が中断しました。もう一度確認してください",
  } as const;
  for (const state of ["preparing", "failed", "cancelled", "interrupted"] as const) {
    const compatibility = { ...summary, state, errorMessage: state === "preparing" ? null : "fixture reason" };
    assert.equal(placementLabel({ ...entry, compatibility }), labels[state]);
  }
  for (const patch of [{ ready: true }, { placementRecorded: false }, { packageId: "other" }, { reviewHash: "other" }]) {
    assert.throws(() => placementLabel({ ...entry, ...patch, compatibility: summary } as never));
  }
});
test("runtime responses must bind the selected bytes, operation, preset and terminal outcome", () => {
  assert.doesNotThrow(() => assertCompatibilitySummary(summary, summary.operationId, entry));
  for (const state of ["failed", "cancelled"] as const) {
    assert.doesNotThrow(() => assertCompatibilitySummary({ ...summary, state, errorMessage: "fixture reason" }, summary.operationId, entry));
  }
  for (const patch of [{ operationId: entry.packageId }, { packageId: summary.operationId }, { reviewHash: "b".repeat(64) }, { reviewHash: "a".repeat(63) }, { adapterRevision: 2 }, { state: "preparing" }, { state: "interrupted", errorMessage: "reason" }, { state: "unknown" }, { errorMessage: "not success" }, { state: "failed" }, { state: "failed", errorMessage: "" }, { state: "failed", errorMessage: "x\0y" }, { state: "failed", errorMessage: "あ".repeat(1366) }]) {
    assert.throws(() => assertCompatibilitySummary({ ...summary, ...patch } as never, summary.operationId, entry));
  }
});
