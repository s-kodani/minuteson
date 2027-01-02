import { useDeletionExchange } from "./deletion-exchange-hook";
import { ErrorNotice } from "./toast";
import {useDeletionNoticeWait} from "./deletion-notice-wait";
import { IconButton } from "./action-icon";
import { invoke, isTauri } from "./ipc.ts";
import { rowMenuReturnTarget } from "./row-menu";
import { IssueNotice, ToastNotice } from "./toast";
import { CommonModal } from "./common-modal";
import { useEffect, useRef, useState } from "react";
import type { DataOperation } from "./data-operation";
import { dataRequest, type DataRequest, type DataSnapshot } from "./data-operation-state";
import { assertAudioDeletionPage, type AudioDeletionPage, type AudioDeletionReceipt } from "./audio-deletion-operation-state";
import { audioDeletionDispositionLabel, audioDeletionNewScope, audioDeletionPhaseLabel, audioDeletionPublishRequest, audioDeletionSimpleReview, audioDeletionSimplePublishRequest } from "./audio-deletion-ui-state";
import { AudioDeletionConfirmation } from "./audio-deletion-confirmation";
import type { useMeetingDeletionAvailability } from "./meeting-deletion-availability";
import { bytesLabel } from "./import-state";
import { stopAllPlayback } from "./playback-barrier";
import { deletionAvailability, deletionReviewReason, permitsDeletionRecovery } from "./deletion-review-reason";
import { runBulk, type BulkRunResult, type BulkTarget } from "./bulk-deletion";
import { audioBulkSpec } from "./bulk-deletion-specs";

export function useAudioDeletion({ operation, locked, withSavedEdits, onDeleted, reload, onProtectionChange, availability }: {
  operation: DataOperation; locked: boolean;
  availability: ReturnType<typeof useMeetingDeletionAvailability>;
  withSavedEdits: (action: () => void | Promise<void>) => Promise<void | "cancelled">;
  /** 1件の音声削除が完了した。手元の一覧だけを直す。 */
  onDeleted: (receipt: AudioDeletionReceipt) => void;
  /** 会議の一覧を読み直す。1件ずつの音声削除の完了と、まとめての音声削除の最後に呼ぶ。 */
  reload: () => Promise<void>;
  onProtectionChange: (protectedNow: boolean) => void;
}) {
  const noticeWaiting=useDeletionNoticeWait();
  const latest = useRef({ operation, locked, withSavedEdits, onDeleted, reload, onProtectionChange, availability }); latest.current = { operation, locked, withSavedEdits, onDeleted, reload, onProtectionChange, availability };
  const { exchange, rpcBusy, running, unknown, setUnknown, error, setError, pending, choice, run } = useDeletionExchange("audio_deletion_not_started");
  const [open, setOpen] = useState(false);
  const [toast, setToast] = useState("");
  const [toastEvent, setToastEvent] = useState("");
  const [page, setPage] = useState<AudioDeletionPage | null>(null), [pageError, setPageError] = useState(""), [pageBusy, setPageBusy] = useState(false);
  const pageEpoch = useRef(0), [understoodId, setUnderstoodId] = useState<string | null>(null), [includeUnknownId, setIncludeUnknownId] = useState<string | null>(null);
  const completed = useRef<string | null>(null), opened = useRef<string | null>(null);
  const dialog = useRef<HTMLDialogElement>(null), heading = useRef<HTMLHeadingElement>(null), opener = useRef<HTMLElement | null>(null);
  // まとめての削除の間は、1件ずつの確認の画面と完了の通知を出さない。
  const bulkActive = useRef(false);
  const s = operation.snapshot, preview = s?.kind === "audio_deletion" ? s.audioDeletionPreview : null, receipt = s?.kind === "audio_deletion" ? s.audioDeletionReceipt : null;
  const listing = operation.audioDeletionListing, protectedNow = rpcBusy || unknown;
  const admission = deletionAvailability(operation.availability);
  const sharedAvailable = admission.available || (permitsDeletionRecovery(admission, listing?.restartRequired));
  const canReviewPending = isTauri() && operation.audioDeletionSupported && !!listing && operation.connected && sharedAvailable && !locked && !protectedNow && !s?.busy;
  const canReviewNew = canReviewPending && !listing?.writeBlocked && !operation.deletionListing?.writeBlocked && !operation.modelDeletionListing?.writeBlocked && !s?.restartRequired && !preview?.pending && !s?.deletionPreview?.pending;
  const reviewUnavailableReason = canReviewNew ? null : deletionReviewReason(operation, { native: isTauri(), supported: operation.audioDeletionSupported, locked, protectedNow, sharedAvailable, listingError: operation.listingErrors.audio });
  const meetingReviewReason = (id: string) => availability.audioDeletionReason(id) || reviewUnavailableReason;
  const canReviewNewId = (id: string) => canReviewNew && !availability.audioDeletionReason(id);
  const canResolve = canReviewPending && !!preview && !receipt && (!s?.restartRequired || preview.pending);
  const understood = !!preview && understoodId === preview.confirmationId, includeUnknown = !!preview && includeUnknownId === preview.confirmationId;
  const protect = async (action: () => Promise<void>) => {
    const op = latest.current.operation, now = op.getSnapshot();
    if (op.audioDeletionListing?.writeBlocked || op.deletionListing?.writeBlocked || op.modelDeletionListing?.writeBlocked || now?.audioDeletionPreview?.pending || now?.deletionPreview?.pending) await run(action);
    else await latest.current.withSavedEdits(async () => run(action));
  };
  const loadPage = async (offset = 0) => {
    const now = latest.current.operation.getSnapshot(), p = now?.kind === "audio_deletion" ? now.audioDeletionPreview : null;
    if (!p || now?.busy || now?.audioDeletionReceipt || audioDeletionSimpleReview(p)) return;
    const epoch = ++pageEpoch.current; setPage(null); setPageError(""); setPageBusy(true);
    try {
      const value = await invoke<AudioDeletionPage>("get_audio_deletion_paths", { confirmationId: p.confirmationId, offset });
      assertAudioDeletionPage(value, p, offset);
      if (epoch === pageEpoch.current && latest.current.operation.getSnapshot()?.audioDeletionPreview?.confirmationId === p.confirmationId) setPage(value);
    } catch (cause) { if (epoch === pageEpoch.current) setPageError(String(cause)); }
    finally { if (epoch === pageEpoch.current) setPageBusy(false); }
  };
  const review = async (id: string, pendingReview: boolean) => {
    if (!(pendingReview ? canReviewPending : canReviewNewId(id))) return;
    const active = rowMenuReturnTarget(document.activeElement instanceof HTMLElement ? document.activeElement : null);
    await protect(async () => {
      // The row menu closes during the edit barrier. The native review
      // acquires a fresh lease and verifies the deletion scope.
      await stopAllPlayback(); opener.current = active; setOpen(false); setToast("");
      await exchange.review({ id, pending: pendingReview, revision: latest.current.operation.getSnapshot()?.revision ?? -1 }, async () => {
        latest.current.operation.accept(await (pendingReview ? invoke<DataSnapshot>("review_pending_audio_deletion", { operationId: id }) : invoke<DataSnapshot>("review_meeting_audio_deletion", { meetingId: id })));
      });
    });
  };
  const send = async (request: DataRequest, revision: number) => {
    await exchange.send(request, revision, async () => {
      latest.current.operation.accept(await invoke<DataSnapshot>("start_data_operation", { request }));
      setOpen(false);
    });
  };
  const submit = async (action: DataRequest["action"]) => {
    if (!canResolve || !preview) return;
    const confirmation = preview.confirmationId, token = s?.token, publishing = action === "publish";
    const simple = audioDeletionSimpleReview(preview);
    if (publishing && (!open || (simple ? !!availability.audioDeletionReason(preview.meetingId) : !understood || !page || pageBusy || !!pageError))) return;
    await protect(async () => {
      await stopAllPlayback();
      const now = latest.current.operation.getSnapshot();
      if (!now || now.kind !== "audio_deletion" || now.token !== token || now.audioDeletionPreview?.confirmationId !== confirmation || !latest.current.operation.connected) throw Error("待機中に音声削除の確認が変更されました。新しい状態を確認してください。");
      if (publishing && simple && latest.current.availability.audioDeletionReason(preview.meetingId)) return;
      const request = publishing ? simple ? audioDeletionSimplePublishRequest(now, confirmation) : audioDeletionPublishRequest(now, confirmation, page, understoodId, includeUnknownId) : dataRequest(now, action);
      await send(request, now.revision);
    });
  };
  const reloadAll = (listChanged = true) => {
    if (listChanged) {
      void latest.current.reload().catch(cause => setError(`音声削除は完了しています。会議一覧を再読込してください: ${String(cause)}`));
      void latest.current.availability.refresh();
    }
    void latest.current.operation.refresh().catch(cause => setError(String(cause)));
  };
  /** 選んだ会議の音声を、1件ずつの音声削除と同じ確認・受付・記録で順に削除する。確認の画面は出さない。 */
  const runBulkAudioDeletion = async (targets: readonly BulkTarget[], progress: (done: number) => void, signal: AbortSignal): Promise<BulkRunResult> => {
    const unstarted = (reason: string): BulkRunResult => ({ succeeded: [], failures: [], notStarted: [...targets], stoppedReason: reason });
    if (!canReviewNew) return unstarted(reviewUnavailableReason ?? "いまは音声の削除を始められません。");
    let result: BulkRunResult | null = null;
    bulkActive.current = true;
    try {
      await protect(async () => {
        result = await runBulk({
          operation: latest.current.operation, exchange, spec: audioBulkSpec,
          // 完了の受領が置き換わる前に、手元の一覧へ反映する。次の会議の確認は受け取った状態だけで進むので、読み直しは最後の1回で足りる。
          afterCompleted: async snapshot => {
            const done = snapshot.audioDeletionReceipt;
            if (!done || completed.current === snapshot.token) return;
            completed.current = snapshot.token;
            if (done.audioDeleted) {
              latest.current.availability.markAudioDeleted(done.meetingId);
              latest.current.onDeleted(done);
            }
          },
        }, targets, progress, signal);
      });
    } finally { bulkActive.current = false; if (result) reloadAll(); }
    return result ?? unstarted("ほかの操作を処理中のため、音声の削除を始められませんでした。");
  };
  const matchesChoice = (now: DataSnapshot, c: NonNullable<typeof choice.current>) => now.kind === "audio_deletion" && now.revision > c.revision && (c.pending ? now.audioDeletionPreview?.operationId === c.id : now.audioDeletionPreview?.meetingId === c.id);
  const retryUnknown = async () => {
    if (running.current || locked || s?.busy) return;
    await protect(async () => {
      if (pending.current) { const p = pending.current; await stopAllPlayback(); await send(p.request, p.revision); }
      else {
        await latest.current.operation.refresh(); const now = latest.current.operation.getSnapshot(), c = choice.current;
        if (now && c && matchesChoice(now, c)) { choice.current = null; setUnknown(false); }
        else throw Error("同じ確認の受付をまだ確定できません。読み直すか、安全な停止を要求してください。");
      }
    });
  };
  const cancel = async () => {
    const now = latest.current.operation.getSnapshot();
    if (running.current || now?.kind !== "audio_deletion" || !now.token) return;
    const token = now.token;
    await run(async () => { latest.current.operation.accept(await invoke<DataSnapshot>("cancel_data_operation", { token })); pending.current = null; choice.current = null; setUnknown(false); setOpen(false); });
  };
  const dismiss = async () => { if (!protectedNow && !s?.busy) { if (preview?.pending || receipt) setOpen(false); else await cancel(); } };
  const quit = async () => { if (!protectedNow && !s?.busy) await run(async () => { await invoke("finish_main_close", { quit: true }); }); };
  useEffect(() => { latest.current.onProtectionChange(protectedNow); return () => { latest.current.onProtectionChange(false); }; }, [protectedNow]);
  useEffect(() => {
    setUnderstoodId(null); setIncludeUnknownId(null); pageEpoch.current++; setPage(null); setPageError(""); setPageBusy(false);
    if (preview && !s?.busy && !receipt && !audioDeletionSimpleReview(preview)) void loadPage();
    return () => { pageEpoch.current++; };
  }, [preview?.confirmationId, s?.busy, !!receipt]);
  useEffect(() => {
    if (!s || s.kind !== "audio_deletion") { setOpen(false); return; }
    if (s.busy || receipt) setOpen(false);
    if (unknown && exchange.reconcile(s, preview?.confirmationId, matchesChoice)) { setError(""); }
    if (s.phase === "ready" && preview && !rpcBusy && !locked && !unknown && opened.current !== preview.confirmationId) { opened.current = preview.confirmationId; if (!bulkActive.current) setOpen(true); }
    if (receipt && completed.current !== s.token) {
      completed.current = s.token; setToastEvent(s.token ?? ""); setError("");
      if (!bulkActive.current) setToast(receipt.audioDeleted ? "音声だけを削除しました。文字起こし・議事録・下書きは保持しています。音声の再生・解析・再解析はできません。" : "音声削除を開始せず保持して中止しました。部分削除の復元ではありません。");
      if (receipt.audioDeleted) {
        latest.current.availability.markAudioDeleted(receipt.meetingId);
        latest.current.onDeleted(receipt);
      }
      if (!bulkActive.current) reloadAll(receipt.audioDeleted);
    }
  }, [s, rpcBusy, locked, unknown]);
  const targetUnavailableReason = preview && audioDeletionSimpleReview(preview) ? availability.audioDeletionReason(preview.meetingId) : null;
  let canDelete = false;
  if (canResolve && open && s && preview) {
    try {
      if (audioDeletionSimpleReview(preview)) {
        audioDeletionSimplePublishRequest(s, preview.confirmationId);
        canDelete = !targetUnavailableReason;
      } else if (understood && page && !pageBusy && !pageError) {
        audioDeletionPublishRequest(s, preview.confirmationId, page, understoodId, includeUnknownId); canDelete = true;
      }
    } catch { /* Fail closed on stale confirmation/page/phase. */ }
  }
  return { reviewNew: (id: string) => review(id, false), reviewPending: (id: string) => review(id, true), canReviewNew, canReviewPending, canResolve,
    canReviewNewId, meetingReviewReason, bulkReason: canReviewNew ? null : reviewUnavailableReason, runBulkAudioDeletion,
    noticeWaiting, reviewUnavailableReason, protectedNow, rpcBusy, unknown, open, setOpen, error, toast, toastEvent, setToast, preview, receipt, listing, page, pageBusy, pageError, loadPage,
    understood, setUnderstood: (v: boolean) => setUnderstoodId(v ? preview?.confirmationId ?? null : null), includeUnknown, setIncludeUnknown: (v: boolean) => setIncludeUnknownId(v ? preview?.confirmationId ?? null : null),
    canDelete, targetUnavailableReason, submit, cancel, dismiss, retryUnknown, quit, dialog, heading, opener };
}
export type AudioDeletionControl = ReturnType<typeof useAudioDeletion>;

export function AudioDeletionPanel({ operation, control: c, meetingTitle }: { operation: DataOperation; control: AudioDeletionControl; meetingTitle?: string }) {
  const s = operation.snapshot, p = c.preview, active = s?.kind === "audio_deletion";
  const simple = !!p && audioDeletionSimpleReview(p);
  const trackKind = (kind: string) => ({ mic: "マイク", system: "システム音声", imported: "取り込み音声", processed: "処理済み音声" } as Record<string, string>)[kind] ?? kind;
  const trackState = (state: string) => ({ ready: "保存済み", interrupted: "中断", failed: "失敗" } as Record<string, string>)[state] ?? state;
  return <>
    <ToastNotice scope="audio" type="deletion-result" eventId={c.toastEvent} message={c.toast} onClose={() => c.setToast("")} />
    <IssueNotice scope={p?.meetingId ?? "deletion"} type="audio-deletion" label="音声削除" message={c.error || (active ? s?.errorMessage : "") || (operation.listingErrors.audio && "削除記録を確認できません。音声削除の受付を保留し、一覧を再確認しています。")} />
    {c.rpcBusy&&c.noticeWaiting&&<p role="status">通知履歴の処理完了を待っています</p>}
    {simple && c.unknown && <div className="analysis-actions"><button type="button" disabled={c.rpcBusy || !!s?.busy} onClick={() => void c.retryUnknown()}>同じ音声削除操作の結果を確認</button><button type="button" disabled={c.rpcBusy || !s?.token} onClick={() => void c.cancel()}>同じ音声操作の安全な停止を要求</button></div>}
    <CommonModal portal hideDismissButton={simple} ref={c.dialog} open={c.open} blocked={c.protectedNow || !!s?.busy} onDismiss={c.dismiss} restoreReady={!c.rpcBusy && !s?.busy && operation.connected} restoreTarget={() => c.opener.current?.isConnected && !c.opener.current.matches(":disabled") ? c.opener.current : document.querySelector<HTMLElement>(".sidebar button")} className="import-dialog data-dialog deletion-dialog" aria-labelledby="audio-deletion-title">
      {simple ? <AudioDeletionConfirmation name={meetingTitle ?? p.meetingId} heading={c.heading} blocked={c.protectedNow || !!s?.busy} canDelete={c.canDelete} reason={c.targetUnavailableReason} onCancel={() => void c.dismiss()} onDelete={() => void c.submit("publish")} /> : <>
      <h2 id="audio-deletion-title" ref={c.heading} tabIndex={-1}>{p?.phase === "reconfirmation" ? p.reconfirmationSourceKind === "native_audio_pending" ? "残りの音声を確認" : "再出現した音声を確認" : "音声だけの削除を確認"}</h2>
      {p && <><h3 className="data-path">会議名（一覧表示）: {meetingTitle ?? "確認できません。会議IDを照合してください。"}</h3><p className="data-path">会議ID: {p.meetingId}<br />操作ID: {p.operationId}</p>
        <p>確認した管理音声だけを削除します。アプリ内では復元できません。音声の再生・解析・再解析と、議事録のリンクからの音声再生ができなくなります。文字起こし・議事録・下書きは保持します。残ったテキストからの議事録生成は音声解析とは別です。</p><p>外部の原本・出力済み文書・バックアップは削除しません。媒体上の安全消去は保証しません。</p>
        <dl className="import-info"><dt>確認時の音声ファイル・容量</dt><dd>{p.audioFiles} 件 · {bytesLabel(p.audioBytes)}</dd><dt>欠落・登録時と変更・未登録音声</dt><dd>{p.missingAudioFiles} / {p.changedAudioFiles} / {p.unregisteredAudioFiles} 件</dd><dt>分類できないファイル（必ず保持）</dt><dd>{p.unclassifiedFiles} 件</dd><dt>保持する解析版・発言・議事録</dt><dd>{p.retained.analysisRevisions} / {p.retained.utterances} / {p.retained.minutesRevisions} 件</dd><dt>保持する下書き</dt><dd>{p.retained.drafts} 件</dd><dt>保持するジョブ・外部出力記録</dt><dd>{p.retained.jobs} / {p.retained.externalExportRecords} 件</dd><dt>確認段階</dt><dd>{audioDeletionPhaseLabel(p.phase)}</dd><dt>処理済みの選択音声</dt><dd>{p.processedFiles} 件（欠落を含み、実際に消したファイル数ではありません。下の全パス一覧の位置とは対応しません）</dd></dl>
        <h3>確認時の音声トラック</h3>{p.tracks.length ? <ul>{p.tracks.map(t => <li key={t.id}>{trackKind(t.kind)} · {trackState(t.state)} · {t.chunks} 区間 · {(t.durationUs / 1_000_000).toLocaleString("ja-JP")} 秒 <span className="data-path">{t.id}</span></li>)}</ul> : <p>登録されたトラックはありません。ファイル一覧を確認してください。</p>}
        {p.phase === "restored_unavailable" && <p role="alert">元の操作 {p.operationId} は復元時の音声利用不可記録です。この記録から音声を削除することはできません。この記録は変更せず保持します。現在の対象を確認し、削除を実行するまで音声を削除しません。</p>}
        {p.pending && !["restored_unavailable", "reconfirmation"].includes(p.phase) && <p role="alert">既に一部の音声を削除している可能性があります。消した音声は復元しません。再検査だけでは削除対象を広げません。</p>}
        {p.includeUnregisteredRecorded !== null && <p>保存済みの方針: 未登録音声を{p.includeUnregisteredRecorded ? "含める" : "含めない"}。続行で方針を変更できません。分類できないファイルは保持します。</p>}
        {p.phase === "reconfirmation" && <p role="alert">{p.reconfirmationSourceKind === "native_audio_pending" ? <>操作 {p.operationId} の音声削除は未完了です。既に消した音声は復元しません。元の削除要求・対象証拠・中断位置を履歴として保持し、同じ操作の現在残っている対象への削除要求を記録して続行します。確認だけでは削除要求を保存せず、音声も削除しません。</> : <>{p.reconfirmationSourceKind === "restored_audio_unavailable" ? <>元の操作 {p.sourceOperationId} は復元時の音声利用不可記録で、削除要求はありません。元の記録と復元履歴を変更せず、</> : <>元の操作 {p.sourceOperationId} は音声削除完了済みです。元の削除要求と履歴を変更せず、</>}新しい操作 {p.operationId} で現在の範囲の削除を要求します。この新しい操作ではまだ音声削除を開始していません。</>}対象が変わった場合はもう一度確認してください。</p>}
        {p.sourceOperationId && p.phase !== "reconfirmation" && <p className="data-path">参照元の記録ID: {p.sourceOperationId}（元の記録は変更しません）</p>}
        <ErrorNotice scope="audio-deletion" type="AudioDeletionPanel-resume" active={!!(p.resumeReason)}>削除を進められません: {p.resumeReason}。対象と未完了記録は保持します。</ErrorNotice>
        {p.reconfirmationAllowed && <button type="button" className="small-secondary" disabled={!c.canResolve} onClick={() => void c.submit("review_remaining")}>{["files", "availability"].includes(p.phase) ? "残り音声を確認（まだ削除しない）" : "再出現した音声を確認（まだ削除しない）"}</button>}
        <h3>確認時のファイル一覧（現在の実在一覧ではありません）</h3>{c.pageBusy && <p role="status">音声対象一覧を読み込み中です。</p>}<ErrorNotice scope="audio-deletion" type="AudioDeletionPanel-paths" active={!!(c.pageError)}>一覧を確認できません: {c.pageError}</ErrorNotice>
        {c.page && <><p>{c.page.total ? c.page.offset + 1 : 0}〜{c.page.offset + c.page.entries.length} / {c.page.total} 件</p><ul className="deletion-paths">{c.page.entries.map(e => <li key={e.relativePath}><span className="data-path">{e.relativePath}</span> — {audioDeletionDispositionLabel(e.disposition)} · {!e.present ? "確認時に欠落" : bytesLabel(e.bytes!)}{e.changed && "・登録時と変更"}</li>)}</ul></>}
        <div className="analysis-actions"><IconButton label="音声対象の前の50件" icon="previous" type="button" className="small-secondary" disabled={c.pageBusy || !c.page || !c.page.offset} onClick={() => void c.loadPage(Math.max(0, (c.page?.offset ?? 0) - 50))} /><IconButton label="音声対象の次の50件" icon="next" type="button" className="small-secondary" disabled={c.pageBusy || c.page?.nextOffset == null} onClick={() => void c.loadPage(c.page!.nextOffset!)} />{c.pageError && <IconButton label="音声対象一覧を再読込" icon="refresh" type="button" className="small-secondary" onClick={() => void c.loadPage()} />}</div>
        {audioDeletionNewScope(p) && p.unregisteredAudioFiles > 0 && <label><input type="checkbox" checked={c.includeUnknown} disabled={!c.canResolve} onChange={e => c.setIncludeUnknown(e.target.checked)} />一覧にある未登録音声も削除対象に含めます。分類できないファイルは保持します。</label>}
        <label><input type="checkbox" checked={c.understood} disabled={!c.canResolve || !p.executeAllowed} onChange={e => c.setUnderstood(e.target.checked)} />対象を確認し、音声の再生・解析・再解析ができなくなり、音声は復元できず、文書と履歴は保持されることを理解しました。</label>
      </>}
      <div className="analysis-actions"><button type="button" className="stop-button" disabled={!c.canDelete} onClick={() => void c.submit("publish")}>{p?.phase === "restored_unavailable" ? "元の利用不可記録からは削除できません" : p?.phase === "reconfirmation" ? "確認した音声を削除" : p?.pending ? "照合して音声削除を続行" : "音声だけを削除する"}</button><button type="button" className="small-secondary" disabled={!c.canResolve} onClick={() => void c.submit("refresh")}>音声の残りを再検査</button>{p?.keepAllowed && p.pending && <button type="button" className="secondary" disabled={!c.canResolve} onClick={() => void c.submit("keep")}>音声を未開始のまま保持して中止</button>}<button type="button" className="small-secondary" disabled={c.protectedNow || !!s?.busy} data-dialog-cancel onClick={() => void c.dismiss()}>{p?.phase === "restored_unavailable" ? "閉じる（元の利用不可記録は残る）" : p?.pending ? "閉じる（音声削除の未完了記録は残る）" : "音声を削除せず閉じる"}</button></div>
      {c.unknown && <div className="analysis-actions"><button type="button" disabled={c.rpcBusy || !!s?.busy} onClick={() => void c.retryUnknown()}>同じ音声削除操作の結果を確認</button><button type="button" className="small-secondary" disabled={c.rpcBusy || !s?.token} onClick={() => void c.cancel()}>同じ音声操作の安全な停止を要求</button></div>}

      </>}
    </CommonModal>
  </>;
}
