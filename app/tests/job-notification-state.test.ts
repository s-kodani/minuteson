import test from "node:test";
import assert from "node:assert/strict";
import { JobNotificationTracker, jobFailureDetail, assertNotificationJobs, noticeName, verifiedFollowUp, verifiedJobOutput, type NotificationJob } from "../src/job-notification-state.ts";
const job = (patch: Partial<NotificationJob> = {}): NotificationJob => ({ id: "job", kind: "transcription", meetingId: "meeting", meetingTitle: "会議A", operationId: "operation", inputHash: "b".repeat(64), specHash: "a".repeat(64), state: "queued", createdAt: 100, updatedAt: 100, attempt: 1, retryOfJobId: null, completedUnits: 0, totalUnits: 2, errorCode: null, pauseReason: null, outputAnalysisId: null, ...patch });
test("direct Markdown success needs an exact receipt and never announces a candidate",()=>{
  const tracker=new JobNotificationTracker(50);tracker.ingest([job({kind:"minutes_generation"})]);
  const done=job({kind:"minutes_generation",state:"succeeded",completedUnits:2,updatedAt:102});tracker.ingest([done]);
  const receipt={job:done,contentHash:"c".repeat(64),publicationState:"markdown"};
  const verified=verifiedJobOutput(done,receipt);assert.equal(verified,"markdown");
  const notice=tracker.confirmOutput(done,verified);assert.match(notice!.message,/議事録を保存/);assert.doesNotMatch(notice!.message,/候補|採用/);
});
test("superseded Markdown generation is acknowledged silently without replacing current human editing",()=>{
  const tracker=new JobNotificationTracker(50);tracker.ingest([job({kind:"minutes_generation"})]);
  const done=job({kind:"minutes_generation",state:"succeeded",completedUnits:2,updatedAt:102});tracker.ingest([done]);
  assert.equal(tracker.confirmOutput(done,verifiedJobOutput(done,{job:done,contentHash:"c".repeat(64),publicationState:"superseded"})),null);
  assert.equal(tracker.ingest([done]).pending.length,0);
});
test("Markdown receipt cannot pass for another kind, incomplete units or a revision candidate",()=>{
  for(const done of [job({state:"succeeded",completedUnits:2}),job({kind:"minutes_generation",state:"succeeded",completedUnits:1}),job({kind:"minutes_generation",state:"succeeded",completedUnits:2,outputAnalysisId:"candidate"})]) {
    assert.throws(()=>verifiedJobOutput(done,{job:done,contentHash:"c".repeat(64),publicationState:"markdown"}));
  }
});
test("startup and restored historical success are silent, with retained latest failed state", () => {
  const tracker = new JobNotificationTracker(200);
  const state = tracker.ingest([job({ state: "failed", errorCode: "engine_failed" })]);
  assert.equal(state.events.length, 0); assert.equal(state.issues.length, 1);
  assert.equal(tracker.ingest([job({ id: "restored", state: "succeeded", outputAnalysisId: "saved", createdAt: 150, updatedAt: 300 })]).pending.length, 0);
});
test("transcription admission and progress are silent; only the verified result is announced", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([]);
  assert.equal(tracker.ingest([job()]).events.length, 0);
  assert.equal(tracker.ingest([job({ state: "running", updatedAt: 101 })]).events.length, 0);
  const completed = job({ state: "succeeded", completedUnits: 2, updatedAt: 102, outputAnalysisId: "candidate" });
  const state = tracker.ingest([completed]); assert.equal(state.events.length, 0); assert.equal(state.pending.length, 1);
  assert.deepEqual(tracker.watchedIds(), [completed.id]);
  assert.match(tracker.confirmOutput(completed, "candidate")!.message, /処理が完了/);
  assert.equal(tracker.confirmOutput(completed, "candidate"), null);
  assert.equal(tracker.ingest([completed]).pending.length, 0);
});
test("failed proof stays pending and missing output cannot announce success", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([job()]);
  const completed = job({ state: "succeeded", updatedAt: 102 }); tracker.ingest([completed]);
  assert.throws(() => tracker.confirmOutput(completed, "candidate"));
  assert.equal(tracker.ingest([completed]).pending.length, 1);
});
test("a new latest retry resolves prior failure without erasing its historical job", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([job()]);
  const failed = job({ state: "failed", updatedAt: 101, errorCode: "engine_failed" });
  const state = tracker.ingest([failed]); assert.equal(state.events[0].important, true);
  assert.equal(state.issues.length, 1); assert.equal(tracker.ingest([failed]).events.length, 0);
  const retry = job({ id: "retry", operationId: "retry-op", createdAt: 102, updatedAt: 102, attempt: 2, retryOfJobId: failed.id });
  const retried = tracker.ingest([retry, failed]); assert.equal(retried.issues.length, 0); assert.equal(retried.healthyGroups.length, 1);
});
test("different newer work cannot hide a watched failure in the same meeting and kind", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([job()]);
  const newer = job({ id: "newer", operationId: "different-work", createdAt: 110, updatedAt: 110 });
  tracker.ingest([newer, job()]);
  const failed = job({ state: "failed", errorCode: "engine_failed", updatedAt: 120 });
  const state = tracker.ingest([newer, failed]);
  assert.equal(state.events[0].topic, "issue"); assert.equal(state.issues[0].id, failed.id);
  assert.ok(tracker.watchedIds().includes(failed.id));
});
test("pause, resume and cancellation of transcription, speaker separation and minutes are silent", () => {
  for (const kind of ["transcription", "diarization", "minutes_generation"] as const) {
    const tracker = new JobNotificationTracker(50); tracker.ingest([job({ kind })]);
    const steps: Partial<NotificationJob>[] = [{ state: "pausing" }, { state: "paused", pauseReason: "recording" }, { state: "queued" }, { state: "running" }, { state: "paused", pauseReason: "user" }, { state: "queued" }, { state: "cancelled" }];
    steps.forEach((patch, index) => assert.equal(tracker.ingest([job({ kind, updatedAt: 101 + index, ...patch })]).events.length, 0, `${kind} ${patch.state}`));
  }
});
test("a new running job and a queued admission of a quiet kind are not announced, but failure and interruption are", () => {
  for (const kind of ["transcription", "diarization", "minutes_generation"] as const) {
    const tracker = new JobNotificationTracker(50); tracker.ingest([]);
    assert.equal(tracker.ingest([job({ kind, state: "running", createdAt: 100 })]).events.length, 0);
    const failed = tracker.ingest([job({ kind, state: "failed", errorCode: "engine_failed", updatedAt: 110 })]);
    assert.equal(failed.events.length, 1); assert.equal(failed.events[0].topic, "issue"); assert.equal(failed.events[0].level, "error"); assert.equal(failed.issues.length, 1);
    const other = new JobNotificationTracker(50); other.ingest([job({ kind })]);
    const interrupted = other.ingest([job({ kind, state: "interrupted", updatedAt: 110 })]);
    assert.equal(interrupted.events.length, 1); assert.equal(interrupted.events[0].level, "warning"); assert.match(interrupted.events[0].message, /再開の確認/);
  }
});
test("manual voice jobs keep their admission and pause notices", () => {
  for (const kind of ["voice_registration", "voice_matching"] as const) {
    const tracker = new JobNotificationTracker(50); tracker.ingest([]);
    assert.match(tracker.ingest([job({ kind })]).events[0].message, /受け付け.*完了は後/);
    assert.match(tracker.ingest([job({ kind, state: "paused", updatedAt: 102, pauseReason: "recording" })]).events[0].message, /録音・取り込み優先/);
    assert.match(tracker.ingest([job({ kind, state: "queued", updatedAt: 103 })]).events[0].message, /再開を受け付け/);
    assert.match(tracker.ingest([job({ kind, state: "cancelled", updatedAt: 104 })]).events[0].message, /取り消し.*現在版は保持/);
  }
});
test("stale progress does not replace newer state; malformed and changed identities are rejected atomically", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([job({ state: "running", updatedAt: 110 })]);
  assert.equal(tracker.ingest([job({ updatedAt: 105 })]).events.length, 0);
  assert.throws(() => tracker.ingest([job({ operationId: "different" })]));
  for (const patch of [{ state: "invented" }, { totalUnits: -1 }, { attempt: 0 }, { specHash: "wrong" }, { outputAnalysisId: undefined }]) assert.throws(() => assertNotificationJobs([job(patch as never)]));
  assert.throws(() => assertNotificationJobs([job(), job()]));
});
test("output proof binds exact meeting, job, operation, fixed input and saved version", () => {
  for (const kind of ["transcription", "diarization"] as const) {
    const completed = job({ kind, state: "succeeded", outputAnalysisId: "saved" });
    const proof = { job: completed, contentHash: "c".repeat(64), publicationState: "candidate" };
    assert.equal(verifiedJobOutput(completed, proof), "candidate");
    assert.equal(verifiedJobOutput(completed, { ...proof, publicationState: "committed" }), "committed");
    for (const patch of [{ id: "other" }, { meetingId: "other" }, { kind: "transcript_cleanup" }, { operationId: "other" }, { inputHash: "d".repeat(64) }, { specHash: "e".repeat(64) }, { state: "running" }, { outputAnalysisId: "other" }]) assert.throws(() => verifiedJobOutput(completed, { ...proof, job: { ...completed, ...patch } }));
    for (const patch of [{ contentHash: "not-a-hash" }, { publicationState: "internal_snapshot" }, { job: null }]) assert.throws(() => verifiedJobOutput(completed, { ...proof, ...patch }));
  }
});
test("stale completion replies cannot regress proven outputs; deleted jobs drop watches", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([job()]);
  const saved = job({ state: "succeeded", outputAnalysisId: "saved", updatedAt: 110 });
  tracker.ingest([saved]); assert.equal(tracker.ingest([job({ updatedAt: 105 })]).pending.length, 1);
  assert.throws(() => tracker.ingest([job({ state: "cancelled", updatedAt: 111 })]));
  tracker.ingest([]); assert.deepEqual(tracker.watchedIds(), []);
});


test("saved minutes have a success notice without a format warning", () => {
  const tracker = new JobNotificationTracker(50);
  tracker.ingest([job({ kind: "minutes_generation" })]);
  const done = job({ kind: "minutes_generation", state: "succeeded", completedUnits: 2, updatedAt: 102 });
  assert.equal(tracker.ingest([done]).issues.length, 0);
  const proof = { job: done, contentHash: "c".repeat(64), publicationState: "markdown", warnings: [] };
  const event = tracker.confirmOutput(done, verifiedJobOutput(done, proof))!;
  assert.equal(event.level, "success");
  assert.equal(event.important, false);
  assert.equal(event.message, "「会議A」の議事録を保存しました");
  assert.equal(tracker.confirmOutput(done, "markdown"), null);
  assert.throws(() => verifiedJobOutput(done, { ...proof, job: { ...done, meetingId: "foreign" } }));
});

test("retained transcription quality failure explains why no result was adopted", () => {
  assert.match(jobFailureDetail("transcription_quality_failed"), /反復が残ったため停止/);
  assert.match(jobFailureDetail("transcription_quality_failed"), /採用していません/);
  assert.equal(jobFailureDetail("engine_failed"), "engine_failed");
});

test("recognition review warnings are validated independently of successful publication",()=>{
 const done=job({state:"succeeded",completedUnits:2,updatedAt:102,outputAnalysisId:"candidate"});
 const receipt={job:done,contentHash:"c".repeat(64),publicationState:"candidate",warnings:["認識できない区間があります"]};
 assert.equal(verifiedJobOutput(done,receipt),"candidate");
 assert.throws(()=>verifiedJobOutput(done,{...receipt,warnings:[{text:"untrusted"}]}),/要確認/);
});

const diarization = (patch: Partial<NotificationJob> = {}) => job({ id: "diar", kind: "diarization", operationId: "diar-op", ...patch });
const followUp = (kind: "speaker_completion" | "voice_matching", patch: Partial<NotificationJob> = {}) => job({ id: kind, kind, operationId: `${kind}-op`, followUpOf: "diar", createdAt: 101, updatedAt: 101, totalUnits: 1, ...patch });
const separated = (state: string) => ({ job: diarization({ state: "succeeded", outputAnalysisId: "saved", updatedAt: 110 }), contentHash: "c".repeat(64), publicationState: "committed", warnings: [] as string[], followUp: state });
test("speaker separation is announced once, after its automatic completion and matching finish", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([]);
  assert.equal(tracker.ingest([diarization()]).events.length, 0);
  const done = diarization({ state: "succeeded", outputAnalysisId: "saved", completedUnits: 2, updatedAt: 110 });
  assert.equal(tracker.ingest([done]).pending.length, 1);
  const completion = followUp("speaker_completion", { state: "running" });
  assert.equal(tracker.ingest([completion, done]).events.length, 0);
  for (let read = 0; read < 2; read++) {
    const proof = { ...separated("pending"), job: done };
    assert.equal(tracker.confirmOutput(done, verifiedJobOutput(done, proof), verifiedFollowUp(done, proof)), null);
    assert.ok(tracker.watchedIds().includes(done.id));
  }
  // 後続の成功は通知に出ず、話者分離の保留も増やさない。
  const completed = followUp("speaker_completion", { state: "succeeded", completedUnits: 1, updatedAt: 120 });
  const matching = followUp("voice_matching", { state: "succeeded", completedUnits: 1, updatedAt: 130 });
  const state = tracker.ingest([matching, completed, done]);
  assert.equal(state.events.length, 0); assert.deepEqual(state.pending.map(j => j.id), [done.id]);
  const proof = { ...separated("completed"), job: done };
  const event = tracker.confirmOutput(done, verifiedJobOutput(done, proof), verifiedFollowUp(done, proof))!;
  assert.equal(event.message, "「会議A」の話者分離が完了しました"); assert.equal(event.level, "success");
  assert.equal(tracker.confirmOutput(done, "committed", "completed"), null);
  assert.equal(tracker.ingest([matching, completed, done]).pending.length, 0);
});
test("a failed follow-up discards the speaker separation success instead of announcing it", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([]);
  const done = diarization({ state: "succeeded", outputAnalysisId: "saved", completedUnits: 2, updatedAt: 110 });
  tracker.ingest([done]);
  assert.equal(tracker.confirmOutput(done, "committed", "failed"), null);
  assert.equal(tracker.ingest([done]).pending.length, 0);
  assert.deepEqual(tracker.watchedIds(), []);
});
test("speaker separation never succeeds without a verified follow-up state", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([]);
  const done = diarization({ state: "succeeded", outputAnalysisId: "saved", completedUnits: 2, updatedAt: 110 });
  tracker.ingest([done]);
  assert.throws(() => tracker.confirmOutput(done, "committed"));
  assert.equal(tracker.ingest([done]).pending.length, 1);
  assert.throws(() => verifiedFollowUp(done, { followUp: "done" }));
  assert.throws(() => verifiedFollowUp(done, {}));
  assert.equal(verifiedFollowUp(job(), {}), null);
  assert.throws(() => verifiedFollowUp(job(), { followUp: "completed" }));
});
test("follow-up work is announced as speaker separation only when it fails or stops", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([]);
  assert.equal(tracker.ingest([followUp("voice_matching", { state: "queued" })]).events.length, 0);
  assert.equal(tracker.ingest([followUp("voice_matching", { state: "running", updatedAt: 102 })]).events.length, 0);
  const failed = followUp("voice_matching", { state: "failed", errorCode: "engine_failed", updatedAt: 103 });
  const state = tracker.ingest([failed]);
  assert.equal(state.events.length, 1); assert.equal(state.events[0].topic, "issue"); assert.equal(state.events[0].level, "error");
  assert.match(state.events[0].message, /「会議A」の話者分離に失敗/);
  assert.equal(noticeName(failed), "話者分離"); assert.equal(state.issues.length, 1);
  const other = new JobNotificationTracker(50); other.ingest([followUp("speaker_completion", { state: "running" })]);
  const stopped = other.ingest([followUp("speaker_completion", { state: "interrupted", updatedAt: 103 })]);
  assert.equal(stopped.events.length, 1); assert.equal(stopped.events[0].level, "warning"); assert.match(stopped.events[0].message, /話者分離が中断/);
});
test("a follow-up success is silent and pends nothing, while a manual one keeps its own notice", () => {
  const tracker = new JobNotificationTracker(50); tracker.ingest([]);
  tracker.ingest([followUp("speaker_completion", { state: "running" })]);
  assert.equal(tracker.ingest([followUp("speaker_completion", { state: "succeeded", completedUnits: 1, updatedAt: 120 })]).pending.length, 0);
  const manual = new JobNotificationTracker(50); manual.ingest([]);
  manual.ingest([followUp("voice_matching", { followUpOf: null, state: "running" })]);
  assert.equal(manual.ingest([followUp("voice_matching", { followUpOf: null, state: "succeeded", completedUnits: 1, updatedAt: 120 })]).pending.length, 1);
});
