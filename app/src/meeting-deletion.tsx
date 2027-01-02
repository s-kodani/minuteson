import { useDeletionExchange } from "./deletion-exchange-hook";
import { DirectoryDeletionConfirmation } from "./directory-deletion-confirmation";
import {useDeletionNoticeWait} from "./deletion-notice-wait";
import { invoke, isTauri } from "./ipc.ts";
import { rowMenuReturnTarget } from "./row-menu";
import { IssueNotice, ToastNotice } from "./toast";
import { CommonModal } from "./common-modal";
import { useEffect, useRef, useState } from "react";
import type { DataOperation } from "./data-operation";
import { dataRequest, type DataRequest, type DataSnapshot } from "./data-operation-state";
import { type DeletionReceipt } from "./deletion-state";
import { stopMeetingPlayback } from "./playback-barrier";
import { useMeetingDeletionAvailability } from "./meeting-deletion-availability";
import { deletionReviewReason, permitsDeletionRecovery } from "./deletion-review-reason";
import { runBulk, type BulkRunResult, type BulkTarget } from "./bulk-deletion";
import { meetingBulkSpec } from "./bulk-deletion-specs";

const checkingDeletion = "削除できる状態か確認しています。";

export function useMeetingDeletion({ operation, locked, withSavedEdits, onDeleted, reload, detailId, menuId, recordingContext }: {
  detailId: string | null; menuId: string | null; recordingContext: string;
  operation: DataOperation; locked: boolean;
  withSavedEdits: (action: () => void | Promise<void>) => Promise<void | "cancelled">;
  /** 1件の削除が完了した。手元の画面と一覧だけを直す。 */
  onDeleted: (receipt: DeletionReceipt) => void;
  /** 会議の一覧を読み直す。1件ずつの削除の完了と、まとめての削除の最後に呼ぶ。 */
  reload: () => Promise<void>;
}) {
  const noticeWaiting=useDeletionNoticeWait();
  const latest = useRef({ operation, locked, withSavedEdits, onDeleted, reload }); latest.current = { operation, locked, withSavedEdits, onDeleted, reload };
  const { exchange, rpcBusy, running, unknown, setUnknown, error, setError, pending, choice, run } = useDeletionExchange("meeting_deletion_not_started");
  const [open, setOpen] = useState(false);
  const [toast, setToast] = useState("");
  const [toastEvent, setToastEvent] = useState("");
  const completed = useRef<string | null>(null), opened = useRef<string | null>(null);
  const dialog = useRef<HTMLDialogElement>(null), heading = useRef<HTMLHeadingElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  // まとめての削除の間は、1件ずつの確認の画面と完了の通知を出さない。
  const bulkActive = useRef(false);
  const s = operation.snapshot, preview = s?.kind === "deletion" ? s.deletionPreview : null;
  const receipt = s?.kind === "deletion" ? s.deletionReceipt : null;
  const audioPreview = s?.kind === "audio_deletion" ? s.audioDeletionPreview : null;
  const freshPreview = s?.phase === "ready" && !s.busy && !receipt && !s.audioDeletionReceipt ? preview ?? audioPreview : null;
  const availability = useMeetingDeletionAvailability(detailId, menuId, freshPreview && !freshPreview.pending ? freshPreview.meetingId : null,
    JSON.stringify([recordingContext, s?.token, s?.phase, s?.busy, operation.connected, operation.availability?.deletionReasonCode, operation.availability?.available, operation.writeState?.readOnly]));
  const listing = operation.deletionListing;
  const protectedNow = rpcBusy || unknown;
  const canInspect = isTauri() && operation.deletionSupported && !!listing && operation.connected && !locked && !rpcBusy && !unknown && !s?.busy;
  // Restart normally forbids all work. A canonical pending deletion alone can
  // use its restricted native resume lane; it never enables ordinary writes.
  const sharedAvailable = !!operation.availability?.available || (permitsDeletionRecovery(operation.availability, listing?.restartRequired));
  const canReviewPending = canInspect && (sharedAvailable || (!listing?.restartRequired && !s?.restartRequired));
  const canReviewMeeting = canInspect && !listing?.writeBlocked && !operation.modelDeletionListing?.writeBlocked && !operation.audioDeletionListing?.writeBlocked && !s?.audioDeletionPreview?.pending && !s?.restartRequired && !preview?.pending;
  const canReviewMeetingId = (id: string) => canReviewMeeting && availability.checkedRows.get(id)?.available === true;
  const reviewUnavailableReason = canReviewMeeting ? null : deletionReviewReason(operation, { native: isTauri(), supported: operation.deletionSupported, locked, protectedNow, sharedAvailable, listingError: operation.listingErrors.meetings });
  const targetReviewReason = (id: string) => availability.error || availability.checkedRows.get(id)?.blockers.map(b => b.reason).join(" ") || (availability.checkedRows.has(id) ? null : checkingDeletion);
  const meetingReviewReason = (id: string) => !canReviewMeeting ? reviewUnavailableReason : targetReviewReason(id);
  const canResolve = canReviewPending && !!preview && !receipt && (!s?.restartRequired || preview.pending);
  // 共有状態の読戻しで対象会議の確認も更新されるため、両方が揃うまで実行ボタンを有効にしない。
  const targetUnavailableReason = preview && !preview.pending
    ? operation.availability ? targetReviewReason(preview.meetingId) : checkingDeletion
    : null;
  const canDelete = preview?.scopeMode === "directory" && canResolve && open && s?.phase === "ready" && !!preview.executeAllowed && !targetUnavailableReason;
  const protect = async (action: () => Promise<void>) => {
    // Pending receipts already fenced writes. Initial review/publication flush
    // edits before that fence; recovery never attempts to rewrite deleted rows.
    if (latest.current.operation.deletionListing?.writeBlocked || latest.current.operation.modelDeletionListing?.writeBlocked || latest.current.operation.audioDeletionListing?.writeBlocked || latest.current.operation.getSnapshot()?.audioDeletionPreview?.pending || latest.current.operation.getSnapshot()?.deletionPreview?.pending) await run(action);
    else await latest.current.withSavedEdits(async () => run(action));
  };
  const review = async (id: string, pendingReview: boolean) => {
    if (!(pendingReview ? canReviewPending || (canInspect && !listing?.restartRequired) : canReviewMeetingId(id))) return;
    const active = rowMenuReturnTarget(document.activeElement instanceof HTMLElement ? document.activeElement : null);
    await protect(async () => {
      await stopMeetingPlayback(pendingReview ? preview?.meetingId ?? listing?.items.find(item => item.operationId === id)?.meetingId ?? "" : id); opener.current = active; setOpen(false); setToast("");
      await exchange.review({ id, pending: pendingReview, revision: latest.current.operation.getSnapshot()?.revision ?? -1 }, async () => {
        latest.current.operation.accept(await (pendingReview ? invoke<DataSnapshot>("review_pending_deletion", { operationId: id }) : invoke<DataSnapshot>("review_meeting_deletion", { meetingId: id })));
      }, () => { void availability.refresh(); });
    });
  };
  const send = async (request: DataRequest, revision: number) => {
    await exchange.send(request, revision, async () => {
      latest.current.operation.accept(await invoke<DataSnapshot>("start_data_operation", { request }));
      setOpen(false);
    }, () => { void availability.refresh(); });
  };
  const submit = async (action: DataRequest["action"]) => {
    if (!canResolve || (action === "publish" && !canDelete)) return;
    const confirmation = preview?.confirmationId;
    if (!confirmation) return;
    await protect(async () => {
      await stopMeetingPlayback(preview?.meetingId ?? "");
      const now = latest.current.operation.getSnapshot(); if (!now) throw Error("削除状態を再確認してください。");
      if (now.deletionPreview?.confirmationId !== confirmation) throw Error("待機中に削除の確認が変更されました。新しい一覧を確認してください。");
      await send(dataRequest(now, action), now.revision);
    });
  };
  const reloadAll = (listChanged = true) => {
    if (listChanged) void latest.current.reload().catch(cause => setError(`削除は完了しています。会議一覧を再読込してください: ${String(cause)}`));
    void latest.current.operation.refresh().catch(cause => setError(String(cause)));
  };
  /** 選んだ会議を、1件ずつの削除と同じ確認・受付・記録で順に削除する。確認の画面は出さない。 */
  const runBulkDeletion = async (targets: readonly BulkTarget[], progress: (done: number) => void, signal: AbortSignal): Promise<BulkRunResult> => {
    const unstarted = (reason: string): BulkRunResult => ({ succeeded: [], failures: [], notStarted: [...targets], stoppedReason: reason });
    if (!canReviewMeeting) return unstarted(reviewUnavailableReason ?? "いまは削除を始められません。");
    let result: BulkRunResult | null = null;
    bulkActive.current = true;
    try {
      await protect(async () => {
        result = await runBulk({
          operation: latest.current.operation, exchange, spec: meetingBulkSpec,
          // 完了の受領が置き換わる前に、手元の一覧から除く。次の会議の確認は受け取った状態だけで進むので、読み直しは最後の1回で足りる。
          afterCompleted: async snapshot => {
            const done = snapshot.deletionReceipt;
            if (!done || completed.current === snapshot.token) return;
            completed.current = snapshot.token;
            if (done.deleted) latest.current.onDeleted(done);
          },
        }, targets, progress, signal);
      });
    } finally { bulkActive.current = false; if (result) reloadAll(); }
    return result ?? unstarted("ほかの操作を処理中のため、削除を始められませんでした。");
  };
  const retryUnknown = async () => {
    if (running.current || locked || s?.busy) return;
    await protect(async () => {
      if (pending.current) { const p = pending.current; await stopMeetingPlayback(preview?.meetingId ?? ""); await send(p.request, p.revision); }
      else { await latest.current.operation.refresh(); const now = latest.current.operation.getSnapshot(), c = choice.current;
        if (c && now?.kind === "deletion" && now.revision > c.revision && (now.busy || ["failed", "cancelled", "attention"].includes(now.phase) || (c.pending ? now.deletionPreview?.operationId === c.id : now.deletionPreview?.meetingId === c.id))) { choice.current = null; setUnknown(false); }
        else throw Error("同じ確認の受付をまだ確定できません。読み直すか、安全な停止を要求してください。");
      }
    });
  };
  const cancel = async () => {
    const now = latest.current.operation.getSnapshot();
    if (running.current || now?.kind !== "deletion" || !now.token) return;
    const token = now.token;
    await run(async () => { latest.current.operation.accept(await invoke<DataSnapshot>("cancel_data_operation", { token })); pending.current = null; choice.current = null; setUnknown(false); setOpen(false); });
  };
  const dismiss = async () => {
    if (rpcBusy || unknown || s?.busy) return;
    if (preview?.pending || receipt) setOpen(false); else await cancel();
  };
  const quit = async () => { if (!rpcBusy && !s?.busy && !unknown) await run(async () => { await invoke("finish_main_close", { quit: true }); }); };
  useEffect(() => {
    if (!s || s.kind !== "deletion") { setOpen(false); return; }
    if (s.busy || receipt) setOpen(false);
    if (unknown && exchange.reconcile(s, preview?.confirmationId, (now, c) => now.kind === "deletion" && now.revision > c.revision && (now.busy || ["failed", "cancelled", "attention"].includes(now.phase) || (c.pending ? now.deletionPreview?.operationId === c.id : now.deletionPreview?.meetingId === c.id)))) { /* 照合の結果だけを使う。ここでは何もしない。 */ }
    if (s.phase === "ready" && preview && !rpcBusy && !locked && !unknown && opened.current !== preview.confirmationId) { opened.current = preview.confirmationId; if (!bulkActive.current) setOpen(true); }
    if (receipt && completed.current !== s.token) {
      completed.current = s.token; setToastEvent(s.token ?? ""); setError("");
      if (!bulkActive.current) setToast(receipt.deleted ? "会議の管理データを削除しました。この操作は取り消せません。" : "ファイル削除を開始せず保持して中止しました。部分削除の復元ではありません。");
      if (receipt.deleted) latest.current.onDeleted(receipt);
      if (!bulkActive.current) reloadAll(receipt.deleted);
    }
  }, [s, rpcBusy, locked, unknown]);
  return { reviewMeeting: (id: string) => review(id, false), reviewPending: (id: string) => review(id, true), canReviewMeeting, canReviewPending, canResolve,
    audioAvailability: availability,
    canReviewMeetingId, meetingReviewReason, targetUnavailableReason, meetingBlockers: (id: string) => availability.checkedRows.get(id)?.blockers ?? [], retryAvailability: availability.refresh,
    noticeWaiting, reviewUnavailableReason, rpcBusy, unknown, protectedNow, open, setOpen, preview, receipt, listing, error, toast, toastEvent, setToast,
    bulkReason: canReviewMeeting ? null : reviewUnavailableReason, runBulkDeletion,
    canDelete, submit, retryUnknown, cancel, dismiss, quit, dialog, heading, opener };
}

export function MeetingDeletionPanel({ operation, control }: { operation: DataOperation; control: ReturnType<typeof useMeetingDeletion> }) {
  const c = control, s = operation.snapshot, p = c.preview;
  const active = s?.kind === "deletion";
  return <>
    <ToastNotice scope="deletion" type="meeting-result" eventId={c.toastEvent} message={c.toast} onClose={() => c.setToast("")} />
    <IssueNotice scope={p?.meetingId ?? "deletion"} type="meeting-deletion" label="会議削除" message={c.error || (active ? s?.errorMessage : "") || (operation.listingErrors.meetings && "削除記録を確認できません。会議削除の受付を保留し、一覧を再確認しています。")} />
    {c.rpcBusy&&c.noticeWaiting&&<p role="status">通知履歴の処理完了を待っています</p>}
    {p?.scopeMode === "directory" && c.unknown && <div className="analysis-actions"><button type="button" disabled={c.rpcBusy || !!s?.busy} onClick={() => void c.retryUnknown()}>削除要求の結果を確認</button><button type="button" disabled={c.rpcBusy || !s?.token} onClick={() => void c.cancel()}>削除を停止</button></div>}
    <CommonModal portal hideDismissButton ref={c.dialog} open={c.open && p?.scopeMode === "directory"} blocked={c.protectedNow || !!s?.busy} onDismiss={c.dismiss} restoreReady={!c.rpcBusy && !s?.busy && operation.connected} restoreTarget={() => c.opener.current?.isConnected && !c.opener.current.matches(":disabled") ? c.opener.current : document.querySelector<HTMLElement>(".sidebar button")} className="import-dialog data-dialog deletion-dialog" aria-labelledby="deletion-confirm-title">
      {p?.scopeMode === "directory" && <DirectoryDeletionConfirmation kind="meeting" name={p.title} directory={p.targetDirectory!} titleId="deletion-confirm-title" heading={c.heading} blocked={c.protectedNow || !!s?.busy} canDelete={c.canDelete} reason={c.targetUnavailableReason} onCancel={() => void c.dismiss()} onDelete={() => void c.submit("publish")} />}
    </CommonModal>
  </>;
}
