import { invoke, isTauri } from "./ipc.ts";
import { listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";
import { SnapshotResource, type SnapshotResourceState } from "./snapshot-resource";
import { sameData } from "./same-data.ts";
import { browserRecoveryFocus, browserSchedule } from "./snapshot-browser";
import type { StageProgress } from "./stage-progress";

export type RecordingPhase = "idle" | "preparing" | "recording" | "stopping" | "saving" | "error";

export interface RecordingSnapshot {
  progress?: StageProgress | null;
  revision: number;
  phase: RecordingPhase;
  elapsedMs: number;
  microphoneConnected: boolean;
  systemAudioConnected: boolean;
  meetingId: string | null;
  sessionId: string | null;
  errorMessage: string | null;
}

/** 経過時間と通し番号を除いた録音の状態。この2つは録音中に毎秒変わる。 */
export type RecordingStatus = Omit<RecordingSnapshot, "elapsedMs" | "revision">;

export type BridgeState<T extends RecordingStatus = RecordingSnapshot> =
  | { kind: "loading" }
  | { kind: "unavailable" }
  | { kind: "error"; message: string }
  | { kind: "ready"; snapshot: T };

const recordingResource = new SnapshotResource<RecordingSnapshot>({
  read: () => invoke<RecordingSnapshot>("get_recording_snapshot"),
  subscribe: accept => listen<RecordingSnapshot>("session-changed", event => accept(event.payload)),
  accept: (current, value) => {
    if (!value || !Number.isSafeInteger(value.revision) || value.revision < 0
      || !["idle", "preparing", "recording", "stopping", "saving", "error"].includes(value.phase)
      || !Number.isFinite(value.elapsedMs) || value.elapsedMs < 0
      || typeof value.microphoneConnected !== "boolean" || typeof value.systemAudioConnected !== "boolean"
      || ![value.meetingId, value.sessionId, value.errorMessage].every(field => field === null || typeof field === "string")) {
      throw Error("録音状態の形式を確認できません。");
    }
    return current && current.revision > value.revision ? current : value;
  },
  intervalMs: 1000, eventIntervalMs: 30000, revision: snapshot => snapshot.revision,
  schedule: browserSchedule, focus: browserRecoveryFocus,
});
const unavailableSubscription = () => () => {};
function useRecordingResource<T>(read: () => T): T {
  return useSyncExternalStore(isTauri() ? recordingResource.subscribe : unavailableSubscription, read);
}
function bridgeState<T extends RecordingStatus>(state: SnapshotResourceState<T>): BridgeState<T> {
  if (!isTauri()) return { kind: "unavailable" };
  if (state.error) return { kind: "error", message: state.error };
  return state.connected && state.snapshot ? { kind: "ready", snapshot: state.snapshot } : { kind: "loading" };
}
export function useRecordingSession(): BridgeState {
  return bridgeState(useRecordingResource(recordingResource.getSnapshot));
}

let status: SnapshotResourceState<RecordingStatus> = recordingResource.getSnapshot();
function readStatus() {
  const state = recordingResource.getSnapshot();
  const next = { ...state, snapshot: state.snapshot && { ...state.snapshot, elapsedMs: 0, revision: 0 } };
  if (!sameData(status, next)) status = next;
  return status;
}
/** メイン画面用。経過時間と通し番号だけの変化では描き直さない。 */
export function useRecordingStatus(): BridgeState<RecordingStatus> {
  return bridgeState(useRecordingResource(readStatus));
}

const readElapsed = () => recordingResource.getSnapshot().snapshot?.elapsedMs ?? 0;
/** 録音の経過時間の表示。毎秒の更新はこの部品だけを描き直す。 */
export function RecordingElapsed() {
  return formatElapsed(useRecordingResource(readElapsed));
}

/** 画面の操作で照合する、いま受け取っている通し番号。 */
export const recordingRevision = () => recordingResource.getSnapshot().snapshot?.revision ?? 0;

export function formatElapsed(elapsedMs: number): string {
  const total = Math.floor(elapsedMs / 1000);
  return [Math.floor(total / 3600), Math.floor((total % 3600) / 60), total % 60]
    .map((part) => String(part).padStart(2, "0"))
    .join(":");
}
