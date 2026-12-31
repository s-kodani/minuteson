import { SalvageHistory } from "./salvage";
import { ErrorNotice } from "./toast";
import { displayNativePath } from "./native-path";
import { backupNotification } from "./backup-notification";
import { invoke, isTauri } from "./ipc.ts";
import { CommonModal } from "./common-modal";
import { useActionConfirmation } from "./confirmation-service";
import { withConfirmedEdits } from "./confirmed-action";
import { waitForDataStop } from "./data-stop";
import { InfoPopover } from "./info-popover";
import { IssueNotice, ToastNotice } from "./toast";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DataOperation } from "./data-operation";
import { dataPhaseLabel, dataRequest, type DataKind, type DataRequest, type DataSnapshot, type RestoreReceipt } from "./data-operation-state";
import { bytesLabel } from "./import-state";
import { assertStorageView, type StorageView } from "./storage-placement-state";
import { topOpenModal } from "./modal-state";

type DataProtection = "operation" | "navigation";

export function DataSavePanel({ operation, visible, locked, withSavedEdits, onProtectionChange, onRestored, onShowMeetings }: {
  operation: DataOperation; visible: boolean; locked: boolean;
  withSavedEdits: (action: () => void | Promise<void>) => Promise<void | "cancelled">;
  onProtectionChange: (active: DataProtection | null) => void;
  onRestored: (receipt: RestoreReceipt) => Promise<void>;
  onShowMeetings: (ids: string[]) => Promise<void>;
}) {
  const { snapshot: s, connected, availability } = operation;
  const latest = useRef(operation); latest.current = operation;
  const confirm = useActionConfirmation(false);
  const conditions = useRef({ locked, unknown: false });
  const [rpcProtection, setRpcProtection] = useState<DataProtection | null>(null);
  const rpcBusy = rpcProtection !== null;
  const rpcRunning = useRef(false);
  const [error, setError] = useState("");
  const [unknown, setUnknown] = useState(false);
  const [open, setOpen] = useState(false);
  const [toast, setToast] = useState("");
  const [toastEvent, setToastEvent] = useState("");
  const [toastDetails, setToastDetails] = useState<string | undefined>();
  const [openError, setOpenError] = useState("");
  const pending = useRef<DataRequest | null>(null);
  const pendingChoice = useRef<{ kind: DataKind; revision: number } | null>(null);
  const autoBackup = useRef<string | null>(null);
  const completed = useRef<string | null>(null);
  const review = useRef<string | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const selectionFocusReturn = useRef<{ token: string; target: HTMLElement } | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const [storage, setStorage] = useState<StorageView | null>(null);
  const [storageError, setStorageError] = useState("");
  conditions.current = { locked, unknown };
  useEffect(() => {
    if (!visible || !isTauri()) return;
    let disposed = false;
    void invoke<StorageView>("get_storage_bootstrap").then(value => {
      assertStorageView(value);
      if (!disposed) { setStorage(value); setStorageError(""); }
    }).catch(cause => { if (!disposed) { setStorage(null); setStorageError(String(cause)); } });
    return () => { disposed = true; };
  }, [visible, s?.revision]);
  useEffect(() => { onProtectionChange(unknown || confirm.pending ? "operation" : rpcProtection); }, [rpcProtection, unknown, confirm.pending, onProtectionChange]);
  const reportFailure = (cause: unknown) => { setError(String(cause)); return true; };
  const run = async (action: () => Promise<void>, propagate = false, protection: DataProtection = "operation") => {
    if (rpcRunning.current) { if (propagate) throw Error("別のデータ操作が実行中です。処理は開始していません。"); return; }
    rpcRunning.current = true; setRpcProtection(protection); setError("");
    try { await action(); }
    catch (cause) { if (propagate) throw cause; reportFailure(cause); }
    finally { rpcRunning.current = false; setRpcProtection(null); }
  };
  const read = async () => { await latest.current.refresh(); };
  const send = async (request: DataRequest) => {
    pending.current = request;
    try {
      latest.current.accept(await invoke<DataSnapshot>("start_data_operation", { request }));
      pending.current = null; setUnknown(false); setOpen(false);
    } catch (cause) {
      setUnknown(true);
      throw Error(`受付結果を確定できません。別の操作を始めず、同じ操作の結果を確認してください: ${String(cause)}`, { cause });
    }
  };
  const submit = async (action: DataRequest["action"]) => {
    if (rpcRunning.current || locked || !latest.current.connected || latest.current.snapshot?.busy) return;
    await withSavedEdits(async () => run(async () => {
      const current = latest.current.getSnapshot();
      if (!current) throw Error("操作の状態を再確認してください。");
      const request = dataRequest(current, action);
      await send(request);
    }));
  };
  const choose = async (kind: DataKind, button: HTMLButtonElement) => {
    if (rpcRunning.current || locked || unknown || s?.busy || !connected || !availability?.available) return;
    button.focus({ preventScroll: true });
    const selectionOpener = button;
    const expected = latest.current.getSnapshot();
    const sameTarget = () => latest.current.connected && !!latest.current.availability?.available && latest.current.getSnapshot()?.revision === expected?.revision && !latest.current.getSnapshot()?.busy;
    const select = async (propagate = false) => {
      const action = async () => run(async () => {
        if (propagate && !sameTarget()) throw Error("選択対象が変更されました。元の画面で再確認してください。選択処理は開始していません。");
        opener.current = selectionOpener;
        setOpen(false); setToast(""); setOpenError("");
        pending.current = null; pendingChoice.current = { kind, revision: latest.current.snapshot?.revision ?? -1 };
        try {
          const selected = await invoke<DataSnapshot>("select_data_operation", { kind });
          // The RPC acknowledges selection, not native-panel completion. Wait
          // for this same token's terminal snapshot and enabled UI below.
          if (selected.token && selectionOpener) selectionFocusReturn.current = { token: selected.token, target: selectionOpener };
          latest.current.accept(selected);
          pendingChoice.current = null; setUnknown(false);
        } catch (cause) {
          setUnknown(true); throw Error(`選択の受付状態を確認してください。新しい復元はまだ確定していません: ${String(cause)}`, { cause });
        }
      }, propagate);
      if (propagate) await withConfirmedEdits(withSavedEdits, action); else await withSavedEdits(action);
    };
    if (expected?.attentionRequired || expected?.retryAllowed) await confirm({ opener: selectionOpener, title: "データ操作の確認内容変更を確認", target: expected.backupPreview?.destination ?? "現在のデータ操作", confirmLabel: "確認内容を変更して選び直す", message: [expected.attentionRequired ? "前の保存結果は未確定です。保存先の実ファイルを確認してから別の操作を開始します。前の結果は変更しません。" : "", expected.retryAllowed ? "現在の確認内容を破棄して選び直します。既存会議と元バックアップは変更しません。" : ""].filter(Boolean).join("\n"), validate: () => !conditions.current.locked && !conditions.current.unknown && !rpcRunning.current && sameTarget(), action: () => select(true), onError: reportFailure });
    else await select();
  };
  const retryUnknown = async () => {
    if (rpcRunning.current || locked) return;
    await withSavedEdits(async () => run(async () => {
      if (pending.current) await send(pending.current);
      else {
        await read();
        const now = latest.current.getSnapshot(), choice = pendingChoice.current;
        if (choice && now && now.revision > choice.revision) { pendingChoice.current = null; setUnknown(false); }
        else throw Error("選択はまだ受付を確認できません。状態の再確認を続けてください。");
      }
    }));
  };
  const cancel = async () => {
    const current = latest.current.getSnapshot();
    if (rpcRunning.current || !current?.token) return;
    const token = current.token;
    const stop = async (propagate = false) => run(async () => {
      latest.current.accept(await invoke<DataSnapshot>("cancel_data_operation", { token }));
      if (propagate) await waitForDataStop(current.token!, current.kind!, async () => { await latest.current.refresh(); return latest.current.getSnapshot(); });
      setOpen(false); pending.current = null; pendingChoice.current = null; setUnknown(false);
    }, propagate);
    if (current.busy) await confirm({ title: "データ操作の安全な取消を確認", target: current.kind === "backup" ? current.backupPreview?.destination ?? "バックアップ" : current.kind === "restore" ? "追加復元" : "データ操作", confirmLabel: "取消を要求して停止を待つ", message: "進行中の処理を取り消します。公開済みの結果と既存会議は保持し、未公開の追加物だけを整理します。停止完了まで書込保護を維持します。", validate: () => !rpcRunning.current && latest.current.getSnapshot()?.token === current.token && latest.current.getSnapshot()?.kind === current.kind && !!latest.current.getSnapshot()?.busy, action: () => stop(true), onError: reportFailure });
    else await stop();
  };
  const dismiss = async () => {
    if (rpcRunning.current || unknown || latest.current.snapshot?.busy) { setError("処理と結果確認が終わってから閉じてください。"); return; }
    await cancel();
  };
  useEffect(() => {
    if (!s) return;
    if (s.kind === "deletion" || s.kind === "audio_deletion" || s.kind === "model_deletion") { setOpen(false); setToast(""); return; }
    if (s.busy) setOpen(false);
    if (unknown) {
      const choice = pendingChoice.current;
      if ((choice && s.revision > choice.revision) || (pending.current?.token === s.token && (s.busy || ["completed", "failed", "cancelled", "attention"].includes(s.phase)))) {
        if (choice) pendingChoice.current = null;
        if (!s.busy) pending.current = null;
        setUnknown(false); if (s.phase === "completed") setError("");
      }
    }
    if (s.phase === "completed" && s.token !== completed.current) {
      completed.current = s.token; setToastEvent(s.token ?? ""); setOpen(false); setError("");
      setToastDetails(backupNotification(s)?.details);
      setToast(s.restoreReceipt ? `会議 ${s.restoreReceipt.meetingIds.length} 件を追加復元しました。` : "バックアップを作成しました。");
      if (s.restoreReceipt) void onRestored(s.restoreReceipt).catch(cause => setOpenError(`復元は完了しています。会議一覧を再読込してください: ${String(cause)}`));
    }
    const confirmation = s.backupPreview?.confirmationId ?? s.restorePreview?.confirmationId;
    if (s.phase === "ready" && confirmation && !rpcBusy && !locked && !unknown && !confirm.pending) {
      if (s.kind === "backup" && !s.backupPreview?.replacesExisting) {
        if (autoBackup.current !== confirmation && connected && availability?.available) {
          autoBackup.current = confirmation; void submit("publish");
        }
      } else if (review.current !== confirmation && visible) {
        review.current = confirmation; setOpen(true);
      }
    }
  }, [s, rpcBusy, locked, unknown, confirm.pending, connected, availability?.available, visible]);
  const canAct = isTauri() && connected && !locked && !rpcBusy && !confirm.pending && !s?.busy && !s?.restartRequired && !unknown && !!availability?.available;
  useLayoutEffect(() => {
    const entry = selectionFocusReturn.current;
    if (!entry || open || !canAct || !visible || !s) return;
    if (s.token !== entry.token) { selectionFocusReturn.current = null; return; }
    if (!["idle", "failed", "cancelled", "completed"].includes(s.phase)) return;
    selectionFocusReturn.current = null;
    const target = entry.target, modal = topOpenModal();
    if (!target.isConnected || target.matches(":disabled") || !target.getClientRects().length || target.closest("[hidden],[inert]") || modal && !modal.contains(target)) return;
    const active = document.activeElement;
    if (active === document.body || active === target || !active?.isConnected || active.matches('main[aria-label="会議ワークスペース"][tabindex="-1"]')) target.focus({ preventScroll: true });
  }, [canAct, open, visible, s]);
  const requestReady = s?.kind !== "deletion" && s?.kind !== "audio_deletion" && s?.kind !== "model_deletion" && !!s?.retryAllowed && !s.attentionRequired;
  const restore = s?.restorePreview;
  const canPublish = canAct && requestReady && (s?.kind === "backup" || (s?.phase === "ready" && !!restore && restore.availableBytes >= restore.requiredBytes));
  const show = async () => run(async () => { setOpenError(""); if (s?.restoreReceipt) await onShowMeetings(s.restoreReceipt.meetingIds); }, false, "navigation");
  return <>
    <ToastNotice scope="data" type="save-result" eventId={toastEvent} message={toast} details={toastDetails} onClose={() => setToast("")} />
    <IssueNotice scope="data" type="save-operation" label="データの保存・復元" message={error || (s?.kind === "model_deletion" ? "" : operation.error) || (s?.kind && ["backup", "restore"].includes(s.kind) ? s.errorMessage : "")} />
    {visible && <section className="analysis-card data-save" aria-label="データと保存">
      <div className="heading-with-info"><h2>データと保存</h2><InfoPopover label="バックアップと追加復元" details={<p>全会議の音声・現在の文字起こし・議事録、登録人物・声を保存します。話者と人物・声の紐付きも保持します。過去の解析・編集・ジョブ履歴、AIモデル本体、端末設定は含みません。追加復元は現在の会議を置き換えず、同じ会議も新しい別会議として追加します。独自暗号化やクラウド同期ではありません。内容を含むファイルは安全な場所へ保管してください。</p>}>全会議の音声・現在の文書・登録人物と声を保存します。復元は別会議として追加し、現在の会議を置き換えません。AIモデル本体は含みません。</InfoPopover></div>
      <div className="analysis-actions data-save-primary-actions">
        <button type="button" disabled={!canAct} onClick={event => void choose("backup", event.currentTarget)}>バックアップを作成</button>
        <button type="button" className="secondary" disabled={!canAct} onClick={event => void choose("restore", event.currentTarget)}>バックアップから追加復元</button>
      </div>
      {storage?.salvageAvailable && <SalvageHistory cleanupUnavailableReason={canAct ? null : "現在は元データを削除できません。保存先の状態と進行中の処理を確認してください。"} />}
      {storage && <>
        <p>会議保存先: <span className="data-path">{displayNativePath(storage.meetingRoot)}</span></p>
        <p>AIモデル保存先: <span className="data-path">{displayNativePath(storage.modelsRoot)}</span></p>
      </>}
      <ErrorNotice scope="data-save" type="storage-read" active={!!(storageError)}>保存先を確認できません: {storageError}</ErrorNotice>
      {!connected && <p role="status">データ操作の状態を確認できるまで変更操作を停止しています。</p>}
      {availability?.reason && !s?.busy && <p role="status">{availability.reason}。停止・完了後にバックアップ／復元できます。</p>}
      {s?.token && !(s.kind === "backup" && s.phase === "completed") && s.kind !== "deletion" && s.kind !== "audio_deletion" && s.kind !== "model_deletion" && <p role="status">{dataPhaseLabel(s.phase)}{s.busy && "。未完成ファイルは利用できません。"}</p>}
      <div className="analysis-actions">
        {unknown && <><button type="button" disabled={rpcBusy || locked || !!s?.busy} onClick={() => void retryUnknown()}>同じ操作の結果を確認</button><button type="button" className="small-secondary" disabled={rpcBusy || !s?.token} onClick={() => void cancel()}>同じ操作を取り消して確認</button></>}
        {s?.busy && s.kind !== "deletion" && s.kind !== "audio_deletion" && s.kind !== "model_deletion" && <button type="button" className="stop-button" disabled={rpcBusy || ["cancelling", "discarding"].includes(s.phase)} onClick={() => void cancel()}>処理を取り消す</button>}
        {requestReady && !s?.busy && !unknown && <><button type="button" className="small-secondary" disabled={!canAct} onClick={() => { opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null; setOpen(true); }}>確認内容を開く</button>{s?.kind === "restore" && <button type="button" className="small-secondary" disabled={!canAct} onClick={() => void submit("refresh")}>同じバックアップを再検証</button>}<button type="button" className="small-secondary" disabled={rpcBusy} onClick={() => void cancel()}>確認内容を破棄</button></>}
      </div>
      {s?.attentionRequired && s.kind !== "deletion" && s.kind !== "audio_deletion" && s.kind !== "model_deletion" && <p role="alert">保存先に公開済みの可能性があります。実ファイルを確認してください。同じ操作での再上書きは行いません。</p>}
      {s?.restoreReceipt && <>{s.restoreReceipt.deletedAudioMeetingCount > 0 && <p role="alert">音声削除済みの会議 {s.restoreReceipt.deletedAudioMeetingCount} 件・音声資産 {s.restoreReceipt.deletedAudioAssetCount} 件は、保存済み文書と音声の欠落情報を復元しました。削除済み音声の再生・再解析はできません。</p>}<button type="button" data-screen-navigation={(!rpcBusy || rpcProtection === "navigation") && !unknown && !confirm.pending ? "write" : undefined} disabled={rpcBusy || locked} onClick={() => void show()}>復元した会議一覧を開く</button></>}
      <ErrorNotice scope="data-save" type="open-result" active={!!(openError)}>{openError}</ErrorNotice>
    </section>}
    <CommonModal ref={dialog} open={open} blocked={rpcBusy || unknown || !!s?.busy} onDismiss={dismiss} restoreReady={!rpcBusy && !locked && !s?.busy && connected && !!availability?.available} restoreTarget={() => opener.current} className="import-dialog data-dialog" aria-labelledby="data-confirm-title">
      <h2 id="data-confirm-title" ref={heading} tabIndex={-1}>{s?.kind === "backup" ? "バックアップの保存先確認" : "バックアップから追加復元"}</h2>
      {s?.backupPreview && <><p>{s.backupPreview.replacesExisting ? "次の既存ファイルを上書きします。元のファイルは置き換えられます。" : "次の保存先にバックアップを作成します。"}</p><p className="data-path">{displayNativePath(s.backupPreview.destination)}</p></>}
      {restore && <>{restore.deletedAudioMeetingCount > 0 && <p role="alert">音声削除済みの会議 {restore.deletedAudioMeetingCount} 件・音声資産 {restore.deletedAudioAssetCount} 件を含みます。保存済み文書と音声の欠落情報を追加しますが、削除済み音声の再生・再解析はできません。</p>}<p>会議 {restore.meetingTitles.length} 件を追加します。現在の会議は置き換えません。同じ会議も新しい別会議として復元されます。</p><dl className="import-info"><dt>必要容量（余裕を含む）</dt><dd>{bytesLabel(restore.requiredBytes)}</dd><dt>保存先の空き容量</dt><dd>{bytesLabel(restore.availableBytes)}</dd></dl><details><summary>追加する会議</summary><ul>{restore.meetingTitles.map((title, i) => <li key={i}>{title}</li>)}</ul></details>{restore.registry && <p>人物 {restore.registry.people} 人・登録した声 {restore.registry.samples} 件（音声あり {restore.registry.audio} 件）・話者と人物の紐付き {restore.registry.links} 件を追加します。同名の既存人物とは統合しません。</p>}<p>AIモデル本体は追加しません。</p><ErrorNotice scope="data-save" type="restore-capacity" active={restore.availableBytes < restore.requiredBytes}>保存先の空き容量が不足しています。容量を確保して再検証してください。</ErrorNotice></>}

      <p>編集内容の保存を待ってから実行します。公開後の結果は取消で削除しません。</p>
      <div className="analysis-actions"><button type="button" disabled={!canPublish} onClick={() => void submit("publish")}>{s?.kind === "backup" ? s.backupPreview?.replacesExisting ? "上書きして作成" : "作成する" : "追加して復元"}</button>{unknown && <><button type="button" disabled={rpcBusy || locked || !!s?.busy} onClick={() => void retryUnknown()}>同じ操作の結果を確認</button><button type="button" className="small-secondary" disabled={rpcBusy || !s?.token} onClick={() => void cancel()}>同じ操作を取り消して確認</button></>}{s?.kind === "restore" && <button type="button" className="small-secondary" disabled={!canAct || !requestReady} onClick={() => void submit("refresh")}>同じバックアップを再検証</button>}<button type="button" className="small-secondary" disabled={rpcBusy || !!s?.busy || unknown} data-dialog-cancel onClick={() => void dismiss()}>取り消して閉じる</button></div>
    </CommonModal>
  </>;
}
