import assert from "node:assert/strict";
import test from "node:test";
import { allJobStates, canPauseJob, isActiveJobState, isExecutingJobState, isJobState, isStoppedJobState, jobNeedsAttention } from "../src/job-states.ts";
import { allRecordingPhases, canStartRecording, isCapturingPhase, isRecordingPhase, isSavingPhase, isWorkingPhase, phaseLabel } from "../src/recording-phase.ts";
import { allJobKinds, jobCompletion, quietJobKind } from "../src/job-kinds.ts";
import { jobLabel } from "../src/analysis-state.ts";
import { assertCloseRecording } from "../src/application-close.ts";

test("処理の状態ごとの判定と表示名", () => {
  assert.deepEqual(allJobStates, ["queued", "running", "pausing", "paused", "interrupted", "succeeded", "failed", "cancelled"]);
  assert.deepEqual(allJobStates.filter(isActiveJobState), ["queued", "running", "pausing", "paused", "interrupted"]);
  assert.deepEqual(allJobStates.filter(canPauseJob), ["queued", "running"]);
  assert.deepEqual(allJobStates.filter(isStoppedJobState), ["paused", "interrupted"]);
  assert.deepEqual(allJobStates.filter(isExecutingJobState), ["running", "pausing"]);
  assert.deepEqual(allJobStates.filter(jobNeedsAttention), ["interrupted", "failed"]);
  assert.deepEqual(allJobStates.map(jobLabel), ["待機", "解析中", "停止処理中", "一時停止", "中断", "完了", "失敗", "取消済み"]);
  assert.equal(isJobState("invented"), false);
  assert.equal(isJobState("toString"), false);
  assert.equal(jobLabel("invented"), "invented");
});

test("録音の段階ごとの判定と表示名", () => {
  assert.deepEqual(allRecordingPhases, ["idle", "preparing", "recording", "stopping", "saving", "error"]);
  assert.deepEqual(allRecordingPhases.filter(canStartRecording), ["idle", "error"]);
  assert.deepEqual(allRecordingPhases.filter(isCapturingPhase), ["preparing", "recording"]);
  assert.deepEqual(allRecordingPhases.filter(isWorkingPhase), ["preparing", "recording", "stopping", "saving"]);
  assert.deepEqual(allRecordingPhases.filter(isSavingPhase), ["stopping", "saving"]);
  assert.deepEqual(allRecordingPhases.map(phase => phaseLabel({ kind: "ready", snapshot: { phase } as never })),
    ["待機中", "準備中", "録音中", "停止中", "保存中", "要対応"]);
  assert.equal(isRecordingPhase("invented"), false);
  assert.equal(isRecordingPhase("toString"), false);
});

test("すべての録音の段階を、終了の確認が受け付ける", () => {
  for (const phase of allRecordingPhases) {
    const owned = phase !== "idle";
    assert.doesNotThrow(() => assertCloseRecording({ revision: 1, phase, elapsedMs: 0, microphoneConnected: false, systemAudioConnected: false,
      meetingId: owned ? "meeting" : null, sessionId: owned ? "session" : null, errorMessage: null }), phase);
  }
});

test("処理の種類ごとの通知と完了の形", () => {
  assert.deepEqual(allJobKinds.filter(quietJobKind), ["transcription", "diarization", "minutes_generation"]);
  assert.deepEqual(allJobKinds.map(jobCompletion), ["analysis", "analysis", "markdown", "voice", "voice", "completion"]);
});
