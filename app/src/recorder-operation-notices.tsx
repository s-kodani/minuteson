import { invoke, isTauri } from "./ipc.ts";
import { listen } from "@tauri-apps/api/event";
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { ToastNotice } from "./toast";
import { emptyOperations, mergeOperations, operationNames, relayOperation, type OperationSnapshot, type OperationSource } from "./recorder-operation-state";
import { useStableState } from "./stable-state";
import { browserFocus, browserSchedule } from "./snapshot-browser";
import { observeSnapshots } from "./snapshot-resource";

const bridge = { read: () => invoke("get_recorder_operation_notices"), publish: (source: OperationSource, expectedRevision: number, message: string | null) => invoke("publish_recorder_operation_notice", { source, expectedRevision, message }) };
const Context = createContext<{ snapshot: OperationSnapshot; error: string; refresh: () => Promise<void>; accept: (value: unknown) => void } | null>(null);
export function RecorderOperationProvider({ children }: { children: ReactNode }) {
  const [snapshot, setSnapshot] = useStableState(emptyOperations), [error, setError] = useStableState("");
  const current = useRef(snapshot), read = useRef<() => Promise<void>>(async () => {});
  const accept = (value: unknown) => { const next = mergeOperations(current.current, value); current.current = next; setSnapshot(next); };
  const acceptRef = useRef(accept); acceptRef.current = accept;
  useEffect(() => {
    if (!isTauri()) return;
    const observation = observeSnapshots<unknown>({
      read: () => bridge.read(),
      subscribe: changed => listen("recorder-operation-notices-changed", () => changed(null)),
      accept: value => { acceptRef.current(value); setError(""); },
      error: cause => setError(String(cause)),
      intervalMs: 1000, recoveryOnly: true, invalidations: true, schedule: browserSchedule, focus: browserFocus,
    });
    read.current = async () => { await observation.refresh(); };
    return () => { read.current = async () => {}; observation.stop(); };
  }, []);
  return <Context.Provider value={{ snapshot, error, accept, refresh: () => read.current() }}>{children}</Context.Provider>;
}
export function useRecorderOperations() {
  const state = useContext(Context); if (!state) throw Error("録音操作の通知接続がありません"); return state;
}
export function useRecorderOperationPublisher(source: OperationSource, message: string, settled: boolean, resolved: boolean) {
  const state = useRecorderOperations(), accept = useRef(state.accept); accept.current = state.accept;
  const queue = useRef(Promise.resolve()), [error, setError] = useState("");
  useEffect(() => {
    // A remounted blank UI is not evidence that an earlier failure resolved.
    if (!isTauri() || !settled || (!message && !resolved)) return;
    let active = true;
    queue.current = queue.current.catch(() => {}).then(async () => {
      if (!active) return;
      try { const next = await relayOperation(bridge, source, message || null, () => active); if (active && next) { accept.current(next); setError(""); } }
      catch (cause) { if (active) setError(String(cause)); }
    });
    return () => { active = false; };
  }, [source, message, settled, resolved]);
  return error;
}
export function RecorderOperationNotifications() {
  const state = useRecorderOperations();
  const dismiss = async (source: OperationSource, expectedRevision: number, eventId: string) => {
    try { state.accept(await invoke("dismiss_recorder_operation_notice", { source, expectedRevision, eventId })); }
    catch { await state.refresh(); }
  };
  return <>
    {state.snapshot.entries.map(e => <ToastNotice key={e.source} scope="recorder-operation" type={e.source} message={!e.dismissed && e.message ? `${operationNames[e.source]}：${e.message}` : ""} level="error" important eventId={e.eventId ?? undefined} onClose={() => { if (e.eventId) void dismiss(e.source, e.revision, e.eventId); }} />)}
  </>;
}
