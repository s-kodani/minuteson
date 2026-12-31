import { sameData } from "./same-data.ts";

export interface SnapshotResourceState<T> {
  snapshot: T | null;
  connected: boolean;
  error: string;
}

export interface SnapshotTransport<T> {
  read: () => Promise<T>;
  subscribe: (accept: (value: T) => void) => Promise<() => void>;
  accept: (current: T | null, value: T) => T;
  intervalMs: number;
  eventIntervalMs?: number;
  revision?: (snapshot: T) => number;
  schedule: (read: () => void, intervalMs: number) => () => void;
  focus: (read: () => void) => () => void;
}

/** One lifecycle per resource key. Events are subscribed before the initial read;
 * delayed failures cannot overwrite newer evidence, and all reads coalesce. */
export class SnapshotResource<T> {
  private state: SnapshotResourceState<T> = { snapshot: null, connected: false, error: "" };
  private listeners = new Set<() => void>();
  private generation = 0;
  private evidence = 0;
  private pending: Promise<void> | null = null;
  private verifyAgain = false;
  private updatePoll: ((restart?: boolean) => void) | null = null;
  private cleanup: (() => void)[] = [];

  private transport: SnapshotTransport<T>;
  constructor(transport: SnapshotTransport<T>) { this.transport = transport; }
  getSnapshot = () => this.state;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    if (this.listeners.size === 1) this.start();
    return () => {
      this.listeners.delete(listener);
      if (!this.listeners.size) this.stop();
    };
  };
  private publish(state: SnapshotResourceState<T>) {
    // 同じ内容の照会結果では参照を保ち、購読側を再描画させない。
    if (sameData(this.state, state)) return;
    this.state = state;
    this.listeners.forEach(listener => listener());
  }
  accept = (value: T) => {
    const snapshot = this.transport.accept(this.state.snapshot, value);
    this.evidence++;
    this.publish({ snapshot, connected: true, error: "" });
  };
  refresh = (verifyAgain = false): Promise<void> => {
    if (this.pending) {
      this.verifyAgain ||= verifyAgain;
      return this.pending;
    }
    const generation = this.generation, evidence = this.evidence;
    const pending = this.transport.read().then(value => {
      if (generation === this.generation && this.listeners.size) this.accept(value);
    }).catch(cause => {
      if (generation === this.generation && evidence === this.evidence && this.listeners.size) {
        this.publish({ ...this.state, connected: false, error: String(cause) });
      }
    }).finally(() => {
      if (this.pending !== pending) return;
      this.pending = null;
      this.updatePoll?.();
      if (this.verifyAgain) {
        this.verifyAgain = false;
        void this.refresh();
      }
    });
    this.pending = pending;
    return pending;
  };
  private start() {
    const generation = ++this.generation;
    const active = () => generation === this.generation;
    const { intervalMs, eventIntervalMs, revision } = this.transport;
    let subscribed = false, subscribing = false;
    let cancelPoll: (() => void) | undefined, delay = 0;
    const updatePoll = (restart = false) => {
      if (!active()) return;
      const nextDelay = subscribed && this.state.connected ? eventIntervalMs ?? intervalMs : intervalMs;
      if (cancelPoll && delay === nextDelay && !restart) return;
      cancelPoll?.();
      delay = nextDelay;
      cancelPoll = this.transport.schedule(() => { void this.refresh(); }, delay);
    };
    this.updatePoll = updatePoll;
    this.cleanup.push(() => cancelPoll?.());
    const subscribe = () => {
      if (subscribing || subscribed) return;
      subscribing = true;
      void this.transport.subscribe(value => {
        if (!active()) return;
        const prior = this.state.snapshot;
        try {
          this.accept(value);
          const next = this.state.snapshot!;
          if (revision && prior !== null && revision(next) > revision(prior) + 1) void this.refresh(true);
          // 遅延・重複イベントで照会の締切を延ばさない。
          if (eventIntervalMs && (prior === null || !revision || revision(next) > revision(prior))) updatePoll(true);
        } catch (cause) {
          this.evidence++;
          this.publish({ ...this.state, connected: false, error: String(cause) });
          updatePoll();
          void this.refresh(true);
        }
      }).then(stop => {
        if (!active()) { stop(); return; }
        this.cleanup.push(stop);
        subscribed = true;
        void this.refresh(true);
      }).catch(() => {
        if (active()) void this.refresh();
      }).finally(() => { subscribing = false; });
    };
    updatePoll();
    this.cleanup.push(this.transport.focus(() => {
      subscribe();
      void this.refresh(true);
    }));
    subscribe();
  }
  private stop() {
    this.generation++;
    this.pending = null;
    this.verifyAgain = false;
    this.updatePoll = null;
    this.cleanup.splice(0).forEach(stop => stop());
    // A new subscriber must verify the retained snapshot before enabling work.
    this.state = { ...this.state, connected: false, error: "" };
  }
}

export interface EventObservation<T> {
  read: () => Promise<T>;
  subscribe: (accept: (value: T) => void) => Promise<() => void>;
  accept: (value: T) => void;
  error: (cause: unknown, source: "read" | "event" | "subscription") => void;
  intervalMs: number;
  invalidations?: boolean;
  /** 正常なときも続ける遅い確認の間隔。指定がなければタイマーを持たない。 */
  settledIntervalMs?: number;
  /** 読み取りは成功したが未確認のものが残る間は true。`intervalMs` で確認を続ける。 */
  unsettled?: () => boolean;
  schedule: SnapshotTransport<T>["schedule"];
  focus: SnapshotTransport<T>["focus"];
}

interface PollingObservation<T> {
  read: () => Promise<unknown>;
  subscribe: (accept: (value: T) => void) => Promise<() => void>;
  accept: (value: T) => void;
  error: (cause: unknown, source: "read" | "event" | "subscription") => void;
  intervalMs: number;
  invalidations?: boolean;
  schedule: SnapshotTransport<T>["schedule"];
  focus: SnapshotTransport<T>["focus"];
}

/** Shared non-React event/poll/focus lifecycle for domain readers with side reads. */
export function observeSnapshots<T>(options: EventObservation<T> & { recoveryOnly: true }): ReturnType<typeof observeEventSnapshots<T>>;
export function observeSnapshots<T>(options: PollingObservation<T> & { recoveryOnly?: false }): {
  refresh: () => Promise<unknown>; accept: (value: T) => void; ready: Promise<void>; stop: () => void;
};
export function observeSnapshots<T>(options: (EventObservation<T> & { recoveryOnly: true }) | (PollingObservation<T> & { recoveryOnly?: false })) {
  if (options.recoveryOnly) return observeEventSnapshots(options);
  let disposed = false, pending: Promise<unknown> | null = null, evidence = 0, again = false;
  const stops: (() => void)[] = [];
  const refresh = (): Promise<unknown> => {
    if (disposed) return Promise.resolve();
    if (pending) { if (options.invalidations) again = true; return pending; }
    pending = (async () => {
      do {
        again = false;
        const readEvidence = evidence;
        try { await options.read(); }
        catch (cause) { if (!disposed && evidence === readEvidence) options.error(cause, "read"); }
      } while (again && !disposed);
    })().finally(() => {
      pending = null;
      if (again && !disposed) void refresh();
    });
    return pending;
  };
  const poll = () => {
    if (disposed) return;
    stops.push(options.schedule(() => { void refresh(); }, options.intervalMs), options.focus(() => { void refresh(); }));
    void refresh();
  };
  const stopPromise = options.subscribe(value => {
    if (disposed) return;
    if (options.invalidations) { void refresh(); return; }
    try { options.accept(value); evidence++; }
    catch (cause) { options.error(cause, "event"); }
  }).then(stop => { if (disposed) stop(); else { stops.push(stop); poll(); } }).catch(cause => {
    if (!disposed) { options.error(cause, "subscription"); poll(); }
  });
  const accept = (value: T) => { if (!disposed) { options.accept(value); evidence++; } };
  return { refresh, accept, ready: stopPromise, stop: () => { disposed = true; stops.splice(0).forEach(stop => stop()); } };
}

/** Healthy subscriptions need no timer (or only the slow `settledIntervalMs`
 * one). Failed verification, a failed subscription registration and unresolved
 * evidence use `intervalMs` until they settle. With `invalidations`, an event is
 * only a signal to read, and one that arrives during a read is never lost. */
function observeEventSnapshots<T>(options: EventObservation<T>) {
  let disposed = false, subscribed = false, failed = false, queued = false;
  let evidence = 0, failure = 0, subscription = 0;
  let pending: Promise<unknown> | null = null, subscribing: Promise<void> | null = null;
  let stopEvents: (() => void) | null = null, stopPoll: (() => void) | null = null, delay: number | undefined;
  const accept = (value: T) => { if (!disposed) { options.accept(value); evidence++; } };
  const schedule = (next: number | undefined) => {
    if (next === delay) return;
    stopPoll?.(); stopPoll = null; delay = next;
    if (next !== undefined) stopPoll = options.schedule(() => {
      // 登録に失敗したままではタイマーを止められないため、登録もやり直す。
      if (!subscribed) void subscribe(true);
      if (!pending) void refresh();
    }, next);
  };
  const settle = () => {
    if (disposed) return;
    schedule(failed || options.unsettled?.() ? options.intervalMs : subscribed ? options.settledIntervalMs : delay);
  };
  const recover = (cause: unknown, source: "read" | "event" | "subscription") => {
    if (disposed) return;
    failure++; failed = true;
    options.error(cause, source);
    settle();
  };
  const refresh = (): Promise<unknown> => {
    if (disposed) return Promise.resolve();
    if (pending) { queued ||= !!options.invalidations; return pending; }
    const readEvidence = evidence, readFailure = failure, readSubscription = subscription;
    queued = false;
    pending = (async () => {
      try {
        const value = await options.read();
        if (disposed) return;
        // A reply begun before failed event validation or a new subscription
        // cannot re-enable controls before the replacement verification.
        if (readFailure !== failure || readSubscription !== subscription) {
          queued ||= subscribed;
          return;
        }
        accept(value);
        if (subscribed) failed = false;
        settle();
      } catch (cause) {
        if (!disposed && readEvidence === evidence) recover(cause, "read");
      }
    })().finally(() => {
      pending = null;
      if (!queued || disposed) return;
      const next = refresh();
      // 合図で読む対象では、呼び出し元も合図より後の読み取りの完了まで待つ。
      return options.invalidations ? next : undefined;
    });
    return pending;
  };
  /** `retry` は定期の登録し直し。同じ失敗は知らせ直さない。 */
  const subscribe = (retry = false): Promise<void> => {
    if (disposed || subscribed) return Promise.resolve();
    if (subscribing) return subscribing;
    subscribing = options.subscribe(value => {
      if (disposed) return;
      if (options.invalidations) { void refresh(); return; }
      try { accept(value); }
      catch (cause) { recover(cause, "event"); void refresh(); }
    }).then(stop => {
      if (disposed) { stop(); return; }
      stopEvents = stop; subscribed = true; subscription++;
      void refresh();
    }).catch(cause => {
      if (retry) return;
      recover(cause, "subscription"); void refresh();
    }).finally(() => { subscribing = null; });
    return subscribing;
  };
  const stopFocus = options.focus(() => {
    if (subscribed) void refresh();
    else void subscribe();
  });
  const ready = subscribe();
  return { refresh, accept, ready, settle, stop: () => {
    if (disposed) return;
    disposed = true; stopPoll?.(); stopEvents?.(); stopFocus();
    stopPoll = null; stopEvents = null;
  } };
}

/** Read-only invalidation events share polling, focus, teardown and queued reads.
 * Domain readers own revision checks and effects; no invalidation carries a DTO. */
export function observeInvalidations(options: {
  read: () => Promise<void>;
  subscribe: (notify: () => void) => Promise<() => void>;
  error: (cause: unknown) => void;
  /** 読み取りかイベント登録に失敗している間と、`unsettled` の間だけの確認の間隔。 */
  intervalMs: number;
  unsettled?: () => boolean;
  schedule: SnapshotTransport<void>["schedule"];
  focus: SnapshotTransport<void>["focus"];
}) {
  return observeSnapshots<void>({ ...options, invalidations: true, recoveryOnly: true, accept: () => {} });
}
