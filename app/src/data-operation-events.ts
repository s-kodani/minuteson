import { listen } from "@tauri-apps/api/event";
import type { DataSnapshot } from "./data-operation-state";
import type { RecordingSnapshot } from "./session";
import { isRecordingPhase, isWorkingPhase } from "./recording-phase.ts";
import type { ImportSnapshot } from "./import-state";

/** データ操作の受付可否を左右する変化の購読。録音と取り込みの通知は進み具合でも
 * 届くため、受付可否に関わる切り替わりだけを合図にする。 */
export async function subscribeDataState(operation: (snapshot: DataSnapshot) => void, changed: () => void): Promise<() => void> {
  let recording: boolean | null = null, importing: boolean | null = null;
  const results = await Promise.allSettled([
    listen<DataSnapshot>("data-operation-changed", event => operation(event.payload)),
    listen("data-state-changed", changed),
    listen<RecordingSnapshot>("session-changed", event => {
      const phase = event.payload?.phase, active = isRecordingPhase(phase) && isWorkingPhase(phase);
      if (active === recording) return;
      recording = active; changed();
    }),
    listen<ImportSnapshot>("audio-import-changed", event => {
      const blocking = !!(event.payload?.busy || event.payload?.recordingBlocked);
      if (blocking === importing) return;
      importing = blocking; changed();
    }),
  ]);
  const stops = results.flatMap(result => result.status === "fulfilled" ? [result.value] : []);
  const failure = results.find(result => result.status === "rejected");
  if (failure) { stops.forEach(stop => stop()); throw failure.reason; }
  return () => stops.forEach(stop => stop());
}
