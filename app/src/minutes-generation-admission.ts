import type { AnalysisJob } from "./analysis-state.ts";

export type MinutesAdmissionJob = AnalysisJob & { meetingId: string; operationId: string };
export const minutesProgressId = (meetingId: string, operationId: string) => `minutes:${meetingId}:${operationId}`;

export interface MinutesAdmission {
  meetingId: string;
  meetingTitle: string;
  operationId: string;
  pending: boolean;
  error: string;
  startedAtMs: number;
  job?: MinutesAdmissionJob;
}

/** A start request outlives its meeting view. Pending requests are deduplicated;
 * a lost acknowledgement retains the same operation ID for an explicit retry. */
export class MinutesAdmissionStore {
  private operations = new Map<string, string>();
  private active = new Map<string, { work: Promise<void>; observed: () => void }>();
  private items = new Map<string, MinutesAdmission>();
  private snapshot: MinutesAdmission[] = [];
  private listeners = new Set<() => void>();
  private newId: () => string;
  constructor(newId: () => string = () => crypto.randomUUID()) { this.newId = newId; }
  getSnapshot = () => this.snapshot;
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  private publish() {
    this.snapshot = [...this.items.values()];
    this.listeners.forEach(listener => listener());
  }
  observe(meetingId: string, operationIds: string[]) {
    for (const [key, id] of this.operations) if (key.startsWith(`${meetingId}:`) && operationIds.includes(id)) this.operations.delete(key);
    const item = this.items.get(meetingId);
    if (item && operationIds.includes(item.operationId)) {
      this.items.delete(meetingId);
      this.active.get(meetingId)?.observed();
      this.publish();
    }
  }
  start(meetingId: string, meetingTitle: string, key: string, submit: (operationId: string) => Promise<MinutesAdmissionJob>): Promise<void> {
    const pending = this.active.get(meetingId);
    if (pending) return pending.work;
    const identity = `${meetingId}:${key}`, operationId = this.operations.get(identity) ?? this.newId();
    this.operations.set(identity, operationId);
    const item = { meetingId, meetingTitle, operationId, pending: true, error: "", startedAtMs: Date.now() };
    this.items.set(meetingId, item);
    let observed!: () => void;
    const observation = new Promise<void>(resolve => { observed = resolve; });
    const request = Promise.resolve().then(() => submit(operationId)).then(job => {
      if (job?.operationId !== operationId || job.meetingId !== meetingId || job.kind !== "minutes_generation") {
        throw Error("議事録生成の受付結果が一致しません。");
      }
      if (this.items.get(meetingId) !== item) return;
      this.items.set(meetingId, { ...item, pending: false, job });
    }).catch(cause => {
      if (this.items.get(meetingId) !== item) return;
      this.items.set(meetingId, { ...item, pending: false, error: String(cause) });
      throw cause;
    });
    const work = Promise.race([request, observation]).finally(() => {
      this.active.delete(meetingId);
      this.publish();
    });
    this.active.set(meetingId, { work, observed });
    this.publish();
    return work;
  }
}

export const minutesAdmissions = new MinutesAdmissionStore();
