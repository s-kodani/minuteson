import test from "node:test";
import assert from "node:assert/strict";
import { acceptMinutesRuntime, minutesRuntimeDetail, observeMinutesRuntime, reconcileMinutesRuntime, type MinutesRuntimeState } from "../src/minutes-runtime-state.ts";
import type { MinutesRuntimeProgress } from "../src/generated/contracts.ts";
import { jobProgress, progressPercent } from "../src/operation-progress-state.ts";
import type { AnalysisJob } from "../src/analysis-state.ts";
const job: AnalysisJob = { id: "job", specHash: "hash", attempt: 1, state: "running", kind: "minutes_generation", completedUnits: 2, totalUnits: 10, errorCode: null, outputAnalysisId: null, pauseReason: null, retryOfJobId: null };
const runtime: MinutesRuntimeProgress = { jobId: "job", specHash: "hash", attempt: 1, unitIndex: 2, invocation: "unit-a", invocationOrder: 3, startedAtUtcMs: 100, sequence: 3, phase: "input", merge: false, elapsedMs: 320000 };
test("current unit details require a matching running job and omit per-unit elapsed time", () => {
  assert.equal(minutesRuntimeDetail(job,runtime), "3工程目：入力を解析中");
  assert.match(minutesRuntimeDetail(job,{...runtime,phase:"generating"})!, /本文を生成中/);
  assert.match(minutesRuntimeDetail(job,{...runtime,backend:"metal"})!, /GPU · 入力を解析中/);
  assert.match(minutesRuntimeDetail(job,{...runtime,backend:"cpu"})!, /CPU · 入力を解析中/);
  assert.match(minutesRuntimeDetail(job,{...runtime,phase:"generating",merge:true})!, /下書きを統合中/);
  const p=jobProgress(job,"会議")!; assert.equal(progressPercent(p.completed,p.total),21);
  for (const changed of [{state:"paused"},{state:"succeeded"},{attempt:2},{id:"other"},{specHash:"new"},{completedUnits:3}]) assert.equal(minutesRuntimeDetail({...job,...changed},runtime),undefined);
});

const percent = (snapshot: AnalysisJob, observation?: MinutesRuntimeState) => {
  const progress = jobProgress(snapshot, "会議", undefined, observation);
  return progress ? progressPercent(progress.completed, progress.total) : null;
};

test("one unit counts admission, four runtime stages, durable result and final saving", () => {
  const single = { ...job, totalUnits: 1, completedUnits: 0 };
  let observation: MinutesRuntimeState | undefined;
  assert.equal(percent({ ...single, state: "queued" }), 16);
  const phases = ["verifying", "starting", "input", "generating", "saving"] as const;
  assert.deepEqual(phases.map((phase, index) => {
    observation = observeMinutesRuntime(observation, { ...runtime, unitIndex: 0, sequence: index + 1, phase });
    return percent(single, observation);
  }), [16, 33, 50, 66, 83]);
  const saving = { ...single, completedUnits: 1 };
  assert.equal(percent(saving, observation), 99);
  assert.match(jobProgress(saving, "会議")!.label, /結果を保存中/);
  for (const state of ["succeeded", "failed", "cancelled"] as const) {
    assert.equal(jobProgress({ ...saving, state }, "会議", undefined, observation), null);
  }
  assert.equal(percent({ ...single, totalUnits: null }, observation), null);
});

test("multiple units and repeated merge batches count peak stage and saved units", () => {
  const mergeJob = { ...job, totalUnits: 3, completedUnits: 1 };
  const first = { ...runtime, merge: true, unitIndex: 1, phase: "saving" } as const;
  const batchDone = observeMinutesRuntime(undefined, first)!;
  assert.equal(percent(mergeJob, batchDone), 62);
  const next = { ...first, invocation: "batch-b", invocationOrder: 4, phase: "verifying", sequence: 1, elapsedMs: 0 } as const;
  const batchTwo = observeMinutesRuntime(batchDone, next)!;
  assert.equal(percent(mergeJob, batchTwo), 62);
  assert.match(jobProgress(mergeJob, "会議", undefined, batchTwo)!.detail!, /モデルと入力を確認中/);
  assert.equal(observeMinutesRuntime(batchTwo, { ...first, sequence: 6 }), batchTwo);
  const followingJob = { ...mergeJob, completedUnits: 2 };
  assert.equal(percent(followingJob, batchTwo), 68);
  const following = observeMinutesRuntime(batchTwo, { ...next, invocation: "next-unit", invocationOrder: 5, unitIndex: 2, phase: "input" });
  assert.equal(percent(followingJob, following), 81);
});

test("pausing and interruption show durable units and reject late events after resumption", () => {
  const running = { ...job, totalUnits: 3, completedUnits: 2 };
  const event = { ...runtime, phase: "saving" } as const;
  const observation = observeMinutesRuntime(undefined, event)!;
  assert.equal(percent(running, observation), 93);
  for (const state of ["pausing", "paused", "interrupted"] as const) {
    const stopped = { ...running, state, updatedAt: 101 };
    assert.equal(percent(stopped, observation), 68);
    const boundary = reconcileMinutesRuntime(observation, stopped)!;
    assert.equal(observeMinutesRuntime(boundary, { ...event, sequence: 7 }), boundary);
    assert.equal(observeMinutesRuntime(boundary, { ...event, invocation: "late", invocationOrder: 4 }), boundary);
    assert.equal(percent(running, boundary), 68);
    const resumed = observeMinutesRuntime(boundary, {
      ...event, startedAtUtcMs: 105, invocation: "resumed", invocationOrder: 5, phase: "starting", sequence: 1, elapsedMs: 0,
    });
    assert.equal(percent(running, resumed), 75);
  }
});
test("stale attempts, stages, invocations and malformed observations cannot replace newer progress", () => {
  assert.deepEqual(acceptMinutesRuntime(undefined,runtime),runtime);
  for (const v of [null, {}, {...runtime,elapsedMs:NaN},{...runtime,unitIndex:-1},{...runtime,merge:"true"},{...runtime,phase:"done"}]) assert.equal(acceptMinutesRuntime(runtime,v),runtime);
  for (const v of [{...runtime,sequence:2},{...runtime,sequence:4,phase:"starting"},{...runtime,unitIndex:1},{...runtime,invocation:"old",invocationOrder:2,startedAtUtcMs:99}]) assert.equal(acceptMinutesRuntime(runtime,v),runtime);
  assert.equal(acceptMinutesRuntime(runtime,{...runtime,sequence:4,phase:"generating"})?.phase,"generating");
  assert.equal(acceptMinutesRuntime(runtime,{...runtime,invocation:"resumed",invocationOrder:4,startedAtUtcMs:100,sequence:1,phase:"verifying",elapsedMs:0})?.invocation,"resumed");
  // An accepted event from another attempt still cannot describe this job.
  assert.equal(minutesRuntimeDetail(job,acceptMinutesRuntime(runtime,{...runtime,attempt:2})),undefined);
});

test("current stdout bytes are optional and display independently of the stage percentage", () => {
  const generating = { ...runtime, phase: "generating", merge: true } as const;
  const legacy = observeMinutesRuntime(undefined, generating)!;
  assert.doesNotMatch(minutesRuntimeDetail(job, legacy.current)!, /出力量/);
  for (const [bytes, label] of [[999, "999 B"], [12_345, "12.3 KB"], [1_234_000, "1.2 MB"]] as const) {
    const measured = observeMinutesRuntime(legacy, { ...generating, sequence: 4, outputBytes: bytes })!;
    assert.equal(percent(job, measured), percent(job, legacy));
    assert.ok(minutesRuntimeDetail(job, measured.current)!.endsWith(`出力量 ${label}`));
    assert.equal(observeMinutesRuntime(measured, { ...generating, sequence: 5, outputBytes: bytes - 1 }), measured);
    assert.equal(minutesRuntimeDetail({ ...job, state: "paused" }, measured.current), undefined);
  }
  for (const outputBytes of [-1, 1.5, Infinity, Number.MAX_SAFE_INTEGER + 1, "12"]) {
    assert.equal(observeMinutesRuntime(legacy, { ...generating, sequence: 4, outputBytes }), legacy);
  }
  const finished = observeMinutesRuntime(legacy, { ...generating, phase: "saving", sequence: 4 })!;
  const nextBatch = observeMinutesRuntime(finished, { ...generating, invocation: "batch-b", invocationOrder: 4, sequence: 1, outputBytes: 30 })!;
  assert.equal(percent(job, nextBatch), percent(job, finished));
  assert.ok(minutesRuntimeDetail(job, nextBatch.current)!.endsWith("出力量 30 B"));
});
