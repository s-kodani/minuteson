import { invoke, isTauri } from "./ipc.ts";
import { subscribeDataState } from "./data-operation-events";
import { observeSnapshots } from "./snapshot-resource";
import { browserFocus, browserSchedule } from "./snapshot-browser";
import { useEffect, useRef } from "react";
import { assertDataJobs, dataJobMissing, progressedDataJobs, type DataJob, assertDataAvailability, acceptDataSnapshot, checkedStorageWriteState, type DataAvailability, type DataSnapshot, type StorageWriteState } from "./data-operation-state";
import { assertDeletionListing, type DeletionListing } from "./deletion-state";
import { assertModelBodyDeletionListing, type ModelBodyDeletionListing } from "./model-deletion-operation-state";
import { assertAudioDeletionListing, type AudioDeletionListing } from "./audio-deletion-operation-state";
import { useStableState } from "./stable-state";

type DeletionListCommand = "get_deletion_items" | "get_model_deletion_items" | "get_audio_deletion_items";
async function readDeletionList<T>(supported: boolean, command: DeletionListCommand, validate: (value: T) => void) {
  if (!supported) return { listing: null, error: "" };
  try {
    const listing = await invoke<T>(command);
    validate(listing);
    return { listing, error: "" };
  } catch (cause) { return { listing: null, error: String(cause) }; }
}

/** 進み具合以外が同じなら、読み直す対象は変わらない。 */
const stateKey = (value: DataSnapshot | null) => value && JSON.stringify({ ...value, revision: 0, progress: null });

export function useDataOperation() {
  const current = useRef<DataSnapshot | null>(null);
  const listeners = useRef(new Set<() => void>());
  const subscribe = (listener: () => void) => {
    listeners.current.add(listener);
    return () => { listeners.current.delete(listener); };
  };
  const [snapshot, setSnapshot] = useStableState<DataSnapshot | null>(null);
  const [connected, setConnected] = useStableState(!isTauri());
  const [availability, setAvailability] = useStableState<DataAvailability | null>(null);
  const [error, setError] = useStableState("");
  const [writeState, setWriteState] = useStableState<StorageWriteState | null>(null);
  const [writeStateError, setWriteStateError] = useStableState("");
  const writeRead = useRef(0);
  // 読み取りに失敗した対象が残る間は、合図を待たずに確認を続ける。
  const failures = useRef(new Set<string>());
  const observationRef = useRef<{ settle: () => void; refresh: () => Promise<unknown> } | null>(null);
  const mark = (key: string, failed: boolean) => {
    if (failed) failures.current.add(key); else failures.current.delete(key);
    observationRef.current?.settle();
  };
  /** 受付の結果が分からない間は、合図を待たずに状態を読み直し続ける。 */
  const awaitEvidence = (owner: string, waiting: boolean) => mark(`evidence:${owner}`, waiting);
  const refreshWriteState = async () => {
    const epoch = ++writeRead.current;
    try {
      const value = checkedStorageWriteState(await invoke("get_storage_write_state"));
      if (epoch === writeRead.current) { setWriteState(value); setWriteStateError(""); mark("write", false); }
    } catch (cause) {
      if (epoch === writeRead.current) { setWriteState(null); setWriteStateError(String(cause)); mark("write", true); }
    }
  };
  const [jobs, setJobs] = useStableState<DataJob[]>([]);
  const [jobsError, setJobsError] = useStableState("");
  const jobsRead = useRef(0);
  const jobRows = useRef<DataJob[]>([]);
  // 読み取り中に届いた進み具合を、古い一覧で戻さない。
  const showJobs = (rows: DataJob[]) => { jobRows.current = progressedDataJobs(rows, current.current); setJobs(jobRows.current); };
  const refreshJobs = async () => {
    const generation = ++jobsRead.current;
    try { const rows: unknown = await invoke("list_data_jobs"); assertDataJobs(rows); if (generation === jobsRead.current) { showJobs(rows); setJobsError(""); mark("jobs", false); } }
    catch (cause) { if (generation === jobsRead.current) { setJobsError(String(cause)); mark("jobs", true); } }
  };
  const dismissJob = async (token: string) => { jobsRead.current++; await invoke("dismiss_data_job", { token }); await refreshJobs(); };

  const [deletionListing, setDeletionListing] = useStableState<DeletionListing | null>(null);
  const [deletionSupported, setDeletionSupported] = useStableState(false);
  const [modelDeletionListing, setModelDeletionListing] = useStableState<ModelBodyDeletionListing | null>(null);
  const [modelDeletionSupported, setModelDeletionSupported] = useStableState(false);
  const [audioDeletionListing, setAudioDeletionListing] = useStableState<AudioDeletionListing | null>(null);
  const [audioDeletionSupported, setAudioDeletionSupported] = useStableState(false);
  const [listingErrors, setListingErrors] = useStableState({ meetings: "", models: "", audio: "" });
  // 読み取り中に次の読み直しが来た一覧は、終わってからもう一度読む。
  const pendingLists = useRef(new Map<string, (() => void) | null>());
  const readEpoch = useRef(0);
  const apply = (next: DataSnapshot) => {
    const value = acceptDataSnapshot(current.current, next);
    const changed = stateKey(value) !== stateKey(current.current);
    // A ready event can precede release of the worker's admission lease.
    // Availability from before selection cannot authorize its next phase.
    if (changed) setAvailability(null);
    current.current = value; setSnapshot(value);
    listeners.current.forEach(listener => listener());
    return changed;
  };
  // コマンドの応答で状態が変わったら、受付可否と一覧も読み直す。
  const accept = (next: DataSnapshot) => { if (apply(next)) void observationRef.current?.refresh(); };
  const readAll = async () => {
    const epoch = ++readEpoch.current;
    void refreshWriteState();
    void refreshJobs();
    try {
      const next = await invoke<DataSnapshot>("get_data_operation");
      apply(next);
      const supported = Object.hasOwn(next, "deletionPreview");
      const modelSupported = Object.hasOwn(next, "modelDeletionPreview");
      const audioSupported = Object.hasOwn(next, "audioDeletionPreview");
      const key = stateKey(next);
      const currentRead = () => epoch === readEpoch.current && stateKey(current.current) === key;
      const fetchList = <T,>(list: keyof typeof listingErrors, enabled: boolean, command: DeletionListCommand,
        validate: (value: T) => void, setListing: (listing: T | null) => void) => {
        const pending = pendingLists.current;
        if (pending.has(list)) {
          pending.set(list, () => fetchList(list, enabled, command, validate, setListing));
          return;
        }
        pending.set(list, null);
        void readDeletionList<T>(enabled, command, validate).then(result => {
          if (pending !== pendingLists.current || stateKey(current.current) !== key) return;
          setListing(result.listing);
          setListingErrors(previous => ({ ...previous, [list]: result.error }));
          mark(list, !!result.error);
        }).finally(() => {
          const again = pending.get(list);
          pending.delete(list);
          if (pending === pendingLists.current) again?.();
        });
      };
      if (currentRead()) {
        setDeletionSupported(supported); setModelDeletionSupported(modelSupported); setAudioDeletionSupported(audioSupported);
        fetchList("meetings", supported, "get_deletion_items", assertDeletionListing, setDeletionListing);
        fetchList("models", modelSupported, "get_model_deletion_items", assertModelBodyDeletionListing, setModelDeletionListing);
        fetchList("audio", audioSupported, "get_audio_deletion_items", assertAudioDeletionListing, setAudioDeletionListing);
      }
      const value = await invoke<DataAvailability>("get_data_operation_availability");
      assertDataAvailability(value);
      if (currentRead()) { setAvailability(value); setConnected(true); setError(""); }
    } catch (cause) {
      if (epoch === readEpoch.current) { setAvailability(null); setConnected(false); setError(String(cause)); }
      throw cause;
    }
  };
  const refresh = async () => {
    try { await readAll(); mark("state", false); }
    catch (cause) { mark("state", true); throw cause; }
  };
  const disconnect = (cause: unknown) => { setConnected(false); setAvailability(null); setError(String(cause)); };
  const receive = (next: DataSnapshot, changed: () => void) => {
    try {
      // 進み具合だけの合図は、中身で手元の一覧を更新すれば足りる。
      if (!apply(next)) {
        const value = current.current!;
        if (!value.busy || dataJobMissing(jobRows.current, value)) void refreshJobs(); else showJobs(jobRows.current);
        return;
      }
      ++readEpoch.current;
    } catch (cause) { disconnect(cause); }
    changed();
  };
  const live = useRef({ refresh, receive });
  live.current = { refresh, receive };
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    const observation = observeSnapshots<unknown>({
      read: () => live.current.refresh(),
      subscribe: changed => subscribeDataState(
        payload => { if (!disposed) live.current.receive(payload, () => changed(null)); },
        () => changed(null),
      ),
      accept: () => {},
      error: disconnect,
      unsettled: () => failures.current.size > 0,
      intervalMs: 1000, recoveryOnly: true, invalidations: true, schedule: browserSchedule, focus: browserFocus,
    });
    observationRef.current = observation;
    return () => { disposed = true; observationRef.current = null; observation.stop(); ++readEpoch.current; ++writeRead.current; ++jobsRead.current; pendingLists.current = new Map(); failures.current.clear(); };
  }, []);
  return { jobs, jobsError, dismissJob, snapshot, connected, availability, deletionListing, deletionSupported, modelDeletionListing, modelDeletionSupported, audioDeletionListing, audioDeletionSupported, listingErrors, writeState, writeStateError, refreshWriteState, error, accept, refresh, awaitEvidence, subscribe, getSnapshot: () => current.current };
}
export type DataOperation = ReturnType<typeof useDataOperation>;
