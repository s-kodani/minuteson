import type { BridgeState, RecordingPhase, RecordingStatus } from "./session";

/** 録音の段階の表。段階の一覧、判定、表示名はここから作る。
 *  段階が増えると、ここに足すまで型検査が失敗する。
 *  canStart：新しい録音を始められる。capturing：音声を取得している。working：録音か保存が進んでいる。 */
const recordingPhases = {
  idle: { label: "待機中", canStart: true, capturing: false, working: false, saving: false },
  preparing: { label: "準備中", canStart: false, capturing: true, working: true, saving: false },
  recording: { label: "録音中", canStart: false, capturing: true, working: true, saving: false },
  stopping: { label: "停止中", canStart: false, capturing: false, working: true, saving: true },
  saving: { label: "保存中", canStart: false, capturing: false, working: true, saving: true },
  error: { label: "要対応", canStart: true, capturing: false, working: false, saving: false },
} satisfies Record<RecordingPhase, { label: string; canStart: boolean; capturing: boolean; working: boolean; saving: boolean }>;

export const allRecordingPhases = Object.keys(recordingPhases) as RecordingPhase[];
export const isRecordingPhase = (phase: unknown): phase is RecordingPhase => typeof phase === "string" && Object.hasOwn(recordingPhases, phase);
export const canStartRecording = (phase: RecordingPhase) => recordingPhases[phase].canStart;
export const isCapturingPhase = (phase: RecordingPhase) => recordingPhases[phase].capturing;
export const isWorkingPhase = (phase: RecordingPhase) => recordingPhases[phase].working;
export const isSavingPhase = (phase: RecordingPhase) => recordingPhases[phase].saving;

export function phaseLabel(state: BridgeState<RecordingStatus>): string {
  if (state.kind === "loading") return "接続中";
  if (state.kind === "unavailable") return "デスクトップ接続なし";
  if (state.kind === "error") return "接続エラー";
  return recordingPhases[state.snapshot.phase].label;
}
