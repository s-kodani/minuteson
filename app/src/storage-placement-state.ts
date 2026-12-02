import { nativeAbsolutePath } from "./native-path.ts";
import { checkedStartupReport } from "./startup-attention-state.ts";

export interface StorageView {
  meetingRoot: string; activeMeetingRoot: string; restartRequired: boolean;
  modelsRoot: string; bootstrapPath: string; revision: number; origin: "default" | "relocated" | "recovered" | "salvaged";
  salvageAvailable?: boolean;
  recovery?: import("./startup-attention-state").StartupRecovery | null;
  pendingOperationId: string | null; pendingTarget: string | null;
  keptMoves: { operationId: string; source: string; destination: string; decisionPending: boolean; interrupted?: boolean }[];
}
export function assertStorageView(s: StorageView): void {
  if (s?.recovery != null) checkedStartupReport({ schemaVersion: 1, phase: "ready", failure: null, recovery: s.recovery });
  const path = (p: unknown) => nativeAbsolutePath(p);
  if (!s || ![s.meetingRoot, s.activeMeetingRoot, s.modelsRoot, s.bootstrapPath].every(path)
    || typeof s.restartRequired !== "boolean" || !Number.isSafeInteger(s.revision) || s.revision < 0
    || !["default", "relocated", "recovered", "salvaged"].includes(s.origin)
    || (s.salvageAvailable !== undefined && typeof s.salvageAvailable !== "boolean")
    || (s.origin === "recovered" && s.recovery == null)
    || (s.meetingRoot !== s.activeMeetingRoot && !s.restartRequired)
    || (s.pendingOperationId !== null && !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u.test(s.pendingOperationId))
    || ((s.pendingOperationId === null) !== (s.pendingTarget === null))
    || (s.pendingTarget !== null && !path(s.pendingTarget))
    || !Array.isArray(s.keptMoves) || s.keptMoves.length > 1024
    || s.keptMoves.some(m => !m || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u.test(m.operationId) || !path(m.source) || !path(m.destination) || m.source === m.destination || typeof m.decisionPending !== "boolean" || (m.interrupted !== undefined && (typeof m.interrupted !== "boolean" || (m.interrupted && m.decisionPending))) || (m.decisionPending && (m.operationId !== s.pendingOperationId || m.destination !== s.pendingTarget)))
    || new Set(s.keptMoves.map(m => m.operationId)).size !== s.keptMoves.length) {
    throw Error("保存先の状態を確認できません。空の保存先へ切り替えません。");
  }
}
