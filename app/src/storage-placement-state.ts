import { nativeAbsolutePath } from "./native-path.ts";
import { checkedStartupReport } from "./startup-attention-state.ts";

export interface StorageView {
  meetingRoot: string; activeMeetingRoot: string; restartRequired: boolean;
  modelsRoot: string; bootstrapPath: string; revision: number; origin: "default" | "relocated" | "recovered" | "salvaged";
  salvageAvailable?: boolean;
  recovery?: import("./startup-attention-state").StartupRecovery | null;
}
export function assertStorageView(s: StorageView): void {
  if (s?.recovery != null) checkedStartupReport({ schemaVersion: 1, phase: "ready", failure: null, recovery: s.recovery });
  const path = (p: unknown) => nativeAbsolutePath(p);
  if (!s || ![s.meetingRoot, s.activeMeetingRoot, s.modelsRoot, s.bootstrapPath].every(path)
    || typeof s.restartRequired !== "boolean" || !Number.isSafeInteger(s.revision) || s.revision < 0
    || !["default", "relocated", "recovered", "salvaged"].includes(s.origin)
    || (s.salvageAvailable !== undefined && typeof s.salvageAvailable !== "boolean")
    || (s.origin === "recovered" && s.recovery == null)
    || (s.meetingRoot !== s.activeMeetingRoot && !s.restartRequired)) {
    throw Error("保存先の状態を確認できません。空の保存先へ切り替えません。");
  }
}
