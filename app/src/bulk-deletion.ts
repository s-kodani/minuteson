import { invoke } from "./ipc.ts";
import { errorMessage } from "./app-error.ts";
import type { DataRequest, DataSnapshot } from "./data-operation-state.ts";
import type { DeletionExchange } from "./deletion-exchange.ts";

/** 「削除」は会議ごと、「音声のみ削除」は音声だけ。どちらも1件ずつの削除と同じ仕組みを使う。 */
export type BulkKind = "delete" | "audio";
export interface BulkTarget { id: string; title: string }
export interface BulkFailure extends BulkTarget { reason: string }
export interface BulkRunResult {
  /** 削除を完了した会議。 */
  succeeded: BulkTarget[];
  /** 処理したが完了しなかった会議と、その理由。 */
  failures: BulkFailure[];
  /** 始めなかった会議（中止、または続けられない状態になったため）。 */
  notStarted: BulkTarget[];
  /** 続けられなくなった理由。ユーザーの中止だけのときは null。 */
  stoppedReason: string | null;
}

/** 1件の処理の結果。stop は、残りを始めてはいけない状態を表す。 */
export type BulkItemOutcome = { ok: true } | { ok: false; reason: string; stop?: boolean };

/** 種類ごとの違い。スナップショットの扱いと確認の判定だけで、実行の順序は共通。 */
export interface BulkSpec {
  reviewCommand: "review_meeting_deletion" | "review_meeting_audio_deletion";
  /** 確認の直前に、その会議の再生などを止める。 */
  stopPlayback: (id: string) => Promise<void>;
  /** 1件ずつの確認が開く条件を満たす新しい確認か。満たさなければ理由を返す（削除は始めない）。 */
  refusal: (snapshot: DataSnapshot, id: string) => string | null;
  /** 確認した内容を実行する削除要求。 */
  request: (snapshot: DataSnapshot) => DataRequest;
  /** 確認の識別子と、完了した受領の有無。 */
  confirmationId: (snapshot: DataSnapshot) => string | null;
  completed: (snapshot: DataSnapshot, id: string) => boolean;
  /** 完了しなかったが記録が残り、ほかの削除を止める状態か。 */
  pendingRecord: (snapshot: DataSnapshot) => boolean;
}

export interface BulkContext {
  operation: {
    getSnapshot: () => DataSnapshot | null;
    accept: (snapshot: DataSnapshot) => void;
    /** スナップショットを受け付けるたびに呼ぶ。戻り値で購読をやめる。 */
    subscribe: (listener: () => void) => () => void;
  };
  exchange: DeletionExchange;
  spec: BulkSpec;
  /** 1件が完了した直後に呼ぶ。完了の受領は次の確認に置き換わる前に、画面側の後処理（一覧の再読込など）へ渡す。 */
  afterCompleted?: (snapshot: DataSnapshot, id: string) => Promise<void> | void;
}

/** 利用者に見せる理由。Error の種別名（「Error: 」）は付けない。 */
const reasonText = (cause: unknown) => cause instanceof Error ? cause.message : errorMessage(cause);
/** 条件を満たすスナップショットが現れるまで待つ。処理中の会議は最後まで待つ。
 * タイマーでは待たない。隠れた画面のタイマーは 1 分に 1 回まで間引かれるため、
 * 状態の通知を受けるたびに確かめる。 */
function waitFor(context: BulkContext, test: (snapshot: DataSnapshot) => boolean): Promise<DataSnapshot> {
  const matched = () => {
    const now = context.operation.getSnapshot();
    return now && test(now) ? now : null;
  };
  return new Promise(resolve => {
    const first = matched();
    if (first) return resolve(first);
    // subscribe は登録だけを行い、その場では listener を呼ばない。
    const stop = context.operation.subscribe(() => {
      const now = matched();
      if (!now) return;
      stop();
      resolve(now);
    });
  });
}

/** 1件の削除。確認 → 受付 → 完了の順を、1件ずつの削除と同じ呼び出しで進める。 */
export async function processBulkItem(context: BulkContext, target: BulkTarget): Promise<BulkItemOutcome> {
  const { operation, exchange, spec } = context;
  const id = target.id;
  try {
    await spec.stopPlayback(id);
    let reviewed: DataSnapshot | null = null;
    try {
      await exchange.review({ id, pending: false, revision: operation.getSnapshot()?.revision ?? -1 }, async () => {
        reviewed = await invoke<DataSnapshot>(spec.reviewCommand, { meetingId: id });
        operation.accept(reviewed);
      });
    } catch (cause) {
      // 受付を確定できないときは、同じ確認の状態が分かるまで次へ進まない。
      return { ok: false, reason: reasonText(cause), stop: exchange.getSnapshot().unknown };
    }
    const token = (reviewed as DataSnapshot | null)?.token ?? null;
    const reviewRevision = (reviewed as DataSnapshot | null)?.revision ?? -1;
    if (!token) return { ok: false, reason: "削除の確認を開始できませんでした。", stop: true };
    const settled = await waitFor(context, s => s.token !== token ? s.revision > reviewRevision : !s.busy);
    if (settled.token !== token) return { ok: false, reason: "削除の確認がほかの操作に置き換わりました。", stop: true };
    const refusal = settled.phase === "ready" ? spec.refusal(settled, id) : settled.errorMessage ?? "削除の確認を作成できませんでした。";
    if (refusal !== null) {
      if (settled.phase === "ready" && !spec.pendingRecord(settled)) {
        // 確認だけで何も削除していない。確認を取り消し、次の会議へ進める状態に戻す。
        try { operation.accept(await invoke<DataSnapshot>("cancel_data_operation", { token })); }
        catch (cause) { return { ok: false, reason: `${refusal}（確認の取消も完了しませんでした: ${reasonText(cause)}）`, stop: true }; }
      }
      return { ok: false, reason: refusal, stop: spec.pendingRecord(settled) };
    }
    await spec.stopPlayback(id);
    const now = operation.getSnapshot();
    const confirmation = now ? spec.confirmationId(now) : null;
    if (!now || now.token !== token || confirmation === null || confirmation !== spec.confirmationId(settled)) {
      return { ok: false, reason: "確認の内容が変わりました。もう一度やり直してください。", stop: true };
    }
    let request: DataRequest;
    try { request = spec.request(now); }
    catch (cause) { return { ok: false, reason: reasonText(cause), stop: true }; }
    try {
      await exchange.send(request, now.revision, async () => { operation.accept(await invoke<DataSnapshot>("start_data_operation", { request })); });
    } catch (cause) {
      const unknown = exchange.getSnapshot().unknown;
      // 受付の前に断られたときは、何も始まっていない確認が残る。次の会議へ進む前に取り消す。
      if (!unknown) {
        try { operation.accept(await invoke<DataSnapshot>("cancel_data_operation", { token })); }
        catch (cancelCause) { return { ok: false, reason: `${reasonText(cause)}（確認の取消も完了しませんでした: ${reasonText(cancelCause)}）`, stop: true }; }
      }
      return { ok: false, reason: reasonText(cause), stop: unknown };
    }
    const end = await waitFor(context, s => s.token !== token ? s.revision > now.revision : s.revision > now.revision && !s.busy);
    if (end.token === token && spec.completed(end, id)) {
      // 完了の受領は、次の会議の確認が始まる前に渡す（画面の再描画に任せると取りこぼす）。
      try { await context.afterCompleted?.(end, id); } catch { /* 完了は確定している。後処理の失敗で削除を失敗にしない。 */ }
      return { ok: true };
    }
    const reason = end.token !== token ? "削除の状態がほかの操作に置き換わりました。" : end.errorMessage ?? "削除を完了できませんでした。";
    // 途中で止まった記録、または再起動が必要な状態は、ほかの削除を受け付けない。
    return { ok: false, reason, stop: end.token !== token || end.attentionRequired || end.restartRequired || spec.pendingRecord(end) };
  } catch (cause) {
    return { ok: false, reason: reasonText(cause), stop: true };
  }
}

/** 選んだ会議を順に処理する。signal の中止は、いまの会議の処理が終わってから効く。 */
export async function runBulk(context: BulkContext, targets: readonly BulkTarget[], progress: (done: number) => void, signal: AbortSignal): Promise<BulkRunResult> {
  const result: BulkRunResult = { succeeded: [], failures: [], notStarted: [], stoppedReason: null };
  let stopped = false;
  for (const [index, target] of targets.entries()) {
    if (stopped || signal.aborted) { result.notStarted.push(target); continue; }
    const outcome = await processBulkItem(context, target);
    if (outcome.ok) result.succeeded.push(target);
    else {
      result.failures.push({ ...target, reason: outcome.reason });
      if (outcome.stop) { stopped = true; result.stoppedReason = outcome.reason; }
    }
    progress(index + 1);
    if (!stopped && !signal.aborted && context.operation.getSnapshot()?.restartRequired) {
      stopped = true; result.stoppedReason = "保存先を切り替えたため、アプリの再起動後に続けられます。";
    }
  }
  return result;
}

/** 続けられない状態を、まだ始めていない会議に伝える文。 */
export const bulkNotStartedNote = (result: BulkRunResult) => result.notStarted.length === 0 ? null
  : result.stoppedReason ? `残り${result.notStarted.length}件は、続けられない状態になったため始めていません。` : `残り${result.notStarted.length}件は、中止したため始めていません。`;
