import { observeSnapshots } from "./snapshot-resource";
import { browserFocus, browserSchedule } from "./snapshot-browser";
import { invoke,isTauri } from "./ipc.ts";
import { IconButton } from "./action-icon";
import { ScopedModal } from "./scoped-modal";
import { useSettingsModalScope } from "./settings-modal-scope";
import { useActionConfirmation } from "./confirmation-service";
import { SavedEditsCancelled, withConfirmedEdits } from "./confirmed-action";
import { InfoPopover } from "./info-popover";
import { infoPosition } from "./info-position";
import { appShortcut } from "./keyboard";
import { IssueNotice, ToastNotice } from "./toast";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect,useId,useLayoutEffect,useRef,useState,type PointerEvent as ReactPointerEvent } from "react";
import { createPortal } from "react-dom";
import "./audio-import.css";
import { acceptImport,bytesLabel,canStartImport,droppedAudio,importLabel,type ImportSnapshot } from "./import-state";
import { sameData } from "./same-data";
import { formatElapsed } from "./session";
import { OperationProgressBar, usePublishProgress } from "./operation-progress";
import { importProgress } from "./operation-progress-state";
import { backgroundReadFailure } from "./background-read-failure";
import { assertCloseImport } from "./application-close";
import { useStableState } from "./stable-state";

const IMPORT_FORMATS = "WAV・MP3・AAC/ALAC M4A・FLACを選択、または1件ドロップ";
/** 「音声を取り込む」。取り込める形式は、マウスを乗せたときとキーボードで移ったときの吹き出しで見せる。 */
function ImportButton({disabled,dragging,onSelect}:{disabled:boolean;dragging:boolean;onSelect:()=>void}) {
  const id=useId(), button=useRef<HTMLButtonElement>(null), tip=useRef<HTMLSpanElement>(null);
  const [open,setOpen]=useState(false);
  const timer=useRef<number|undefined>(undefined);
  const later=(next:boolean,delay:number)=>{window.clearTimeout(timer.current);timer.current=window.setTimeout(()=>setOpen(next),delay);};
  const set=(next:boolean)=>{window.clearTimeout(timer.current);setOpen(next);};
  useEffect(()=>()=>window.clearTimeout(timer.current),[]);
  useEffect(()=>{if(dragging)set(false);},[dragging]);
  // WebKit は、取り込みの確認を閉じて戻したフォーカスも :focus-visible にする。
  // 押した後は、Tab で移り直すまでキーボードのフォーカスとして扱わない。
  const pressed=useRef(false);
  useEffect(()=>{
    const tab=(event:KeyboardEvent)=>{if(event.key==="Tab")pressed.current=false;};
    document.addEventListener("keydown",tab,true);
    return()=>document.removeEventListener("keydown",tab,true);
  },[]);
  const byKeyboard=()=>!pressed.current&&!!button.current?.matches(":focus-visible");
  useLayoutEffect(()=>{
    const element=tip.current, anchor=button.current;
    if(!open||!element||!anchor)return;
    element.showPopover();
    const place=()=>{
      const view={left:0,top:0,width:document.documentElement.clientWidth,height:document.documentElement.clientHeight};
      element.style.width="max-content";
      // offsetWidth は小数を丸めるため、切り上げないと最後の1文字だけが折り返す。
      const placement=infoPosition(anchor.getBoundingClientRect(),view,element.offsetHeight,Math.ceil(element.getBoundingClientRect().width));
      Object.assign(element.style,{width:`${placement.width}px`,left:`${placement.left}px`,top:`${placement.top}px`});
    };
    place();
    // 開いたポップオーバーはアプリのショートカットを止めるため、キー操作より先に閉じる。
    const key=(event:KeyboardEvent)=>{
      if(appShortcut(event)==="cancel"){event.preventDefault();event.stopImmediatePropagation();}
      element.hidePopover();set(false);
    };
    document.addEventListener("keydown",key,true);
    document.addEventListener("scroll",place,true);
    window.addEventListener("resize",place);
    return()=>{
      document.removeEventListener("keydown",key,true);
      document.removeEventListener("scroll",place,true);
      window.removeEventListener("resize",place);
      if(element.matches(":popover-open"))element.hidePopover();
    };
  },[open]);
  const enter=(event:ReactPointerEvent)=>{if(event.pointerType==="mouse"&&!dragging)later(true,200);};
  const leave=()=>{if(!byKeyboard())later(false,150);};
  return <span className="import-tip-anchor" data-disabled={disabled||undefined} onPointerEnter={enter} onPointerLeave={leave}>
    <button ref={button} type="button" className="secondary" disabled={disabled} aria-describedby={id} onFocus={()=>{if(byKeyboard())set(true);}} onBlur={()=>set(false)} onClick={event=>{pressed.current=true;event.currentTarget.focus({preventScroll:true});onSelect();set(false);}}>音声を取り込む</button>
    <span ref={tip} id={id} popover="manual" role="tooltip" className="import-tip">{IMPORT_FORMATS}</span>
  </span>;
}

const defaultTitle = (source: ImportSnapshot) => source.fileName?.replace(/\.[^.]+$/u, "") ?? "";
function editedInput(source: ImportSnapshot | null, input: { title: string }) {
  return source?.phase === "ready" && input.title !== defaultTitle(source);
}
export function AudioImportPanel({locked,recordingActive,visible,overlayHost,modelCleanupActive=false,showNewRecording=true,withSavedEdits,onSaved,onNewRecording,actionsHost}: {
  actionsHost:HTMLElement|null;
  locked:boolean;recordingActive:boolean;visible:boolean;showNewRecording?:boolean;modelCleanupActive?:boolean;
  overlayHost:HTMLElement|null;
  withSavedEdits:(action:()=>void|Promise<void>)=>Promise<void | "cancelled">;onSaved:(id:string)=>Promise<void>;onNewRecording:()=>void|Promise<void>;
}) {
  const confirm = useActionConfirmation(locked || recordingActive);
  const [snapshot,setSnapshot]=useState<ImportSnapshot|null>(null);
  const [open,setOpen]=useState(false),[busy,setBusy]=useState(false),[error,setError]=useState("");
  const [readStatus,setReadStatus]=useStableState("");
  const [readFailure]=useState(()=>backgroundReadFailure("audio_import_status"));
  const [title,setTitle]=useState("");
  const [hover,setHover]=useState(false);
  const scope=useSettingsModalScope();
  const ownDialog=useRef<HTMLDialogElement>(null),dialog=scope?.dialog??ownDialog,opener=useRef<HTMLElement|null>(null);
  const snapshotRef=useRef(snapshot),selectRef=useRef<(path:string|null)=>Promise<void>>(async()=>{});
  const inputSource = useRef({ token: null as string | null, ready: false });
  const observationRef=useRef<{refresh:()=>Promise<unknown>}|null>(null);
  const delivered=useRef<string|null>(null),mounted=useRef(true), selecting=useRef(false);
  const [openFailed,setOpenFailed]=useState(false);
  const lastProgress = importProgress(snapshot);
  const progress = lastProgress && readStatus
    ? { ...lastProgress, detail: [lastProgress.detail, readStatus].filter(Boolean).join(" · ") }
    : lastProgress;
  usePublishProgress("audio-import", [progress]);
  const accept=(next:ImportSnapshot)=>{
    const value=acceptImport(snapshotRef.current,next);
    if (value !== next) return;
    // 同じ内容の照会結果では参照を保ち、再描画しない。
    if (!sameData(snapshotRef.current, value)) { snapshotRef.current=value; setSnapshot(value); }
    const source = inputSource.current;
    const newInspection = value.phase === "inspecting" && source.token !== value.token;
    const newSelection = value.phase === "ready" && (source.token !== value.token || !source.ready);
    if (newInspection || newSelection) {
      inputSource.current = { token: value.token, ready: newSelection };
      setTitle(newSelection ? defaultTitle(value) : "");
    }
    readFailure.recovered(); setReadStatus("");
  };
  const reportFailure=(cause:unknown)=>{ setError(String(cause)); return true; };
  snapshotRef.current=snapshot;
  const inputRef = useRef({ title });
  inputRef.current = { title };
  useEffect(()=>{
    mounted.current=true;
    if(!isTauri())return;
    const clearHover=()=>setHover(false);
    window.addEventListener("blur",clearHover);
    let disposed=false;const stops:(()=>void)[]=[];
    const eventFailure=backgroundReadFailure("audio_import_subscription");
    const acceptObserved = (value: ImportSnapshot) => {
      assertCloseImport(value);
      accept(value);
    };
    // 通知の登録と読み取りが成功している間は、定期的には読まない。
    const observation = observeSnapshots<ImportSnapshot>({
      read: () => invoke<ImportSnapshot>("get_audio_import"),
      subscribe: read => listen<ImportSnapshot>("audio-import-changed", event => read(event.payload)),
      accept: value => { acceptObserved(value); eventFailure.recovered(); },
      error: (cause, source) => {
        if (source !== "read") { eventFailure.failed(cause); return; }
        if (readFailure.failed(cause)) setReadStatus("音声の取り込み状況を確認できません。自動で再確認しています。");
      },
      intervalMs: 1000, recoveryOnly: true, schedule: browserSchedule, focus: browserFocus,
    });
    observationRef.current = observation;
    void getCurrentWebview().onDragDropEvent(event=>{
      if(disposed)return;
      setHover(event.payload.type==="enter"||event.payload.type==="over");
      if(event.payload.type==="drop"){
        try{void selectRef.current(droppedAudio(event.payload.paths));}catch(cause){setError(String(cause));}
      }
    }).then(stop=>{if(disposed)stop();else stops.push(stop);}).catch(cause=>setError(`音声ドロップを接続できません: ${String(cause)}`));
    // Catch missed events and lost RPC responses using revisioned native state.
    return ()=>{disposed=true;mounted.current=false;observationRef.current=null;window.removeEventListener("blur",clearHover);observation.stop();stops.forEach(stop=>stop());};
  },[]);
  useEffect(()=>{
    const id=snapshot?.saved?.meetingId;
    if(!id||delivered.current===id)return;
    delivered.current=id;
    void openSaved(id);
  },[snapshot?.saved?.meetingId,onSaved]);
  const openSaved=async(id:string)=>{
    setOpenFailed(false);setError("");setBusy(true);
    try{await onSaved(id);if(mounted.current)setOpen(false);}
    catch(cause){if(mounted.current){setOpenFailed(true);setError(`音声は保存済みですが会議を開けません: ${String(cause)}`);}}
    finally{if(mounted.current)setBusy(false);}
  };
  // 受付の応答が失われると、通知も届かなかった場合に画面が古いまま残るため、読み直して確かめる。
  const verifyOnFailure=(reply:Promise<ImportSnapshot>)=>reply.catch(cause=>{void observationRef.current?.refresh();throw cause;});
  const select=async(path:string|null)=>{
    if (modelCleanupActive) return;
    if(selecting.current||busy||snapshotRef.current?.busy||locked||recordingActive||snapshotRef.current?.recordingBlocked){setError("録音・取り込み・保存中は音声を選べません。");return;}
    const sourceOpener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const previous = snapshotRef.current;
    const expectedInput = JSON.stringify(inputRef.current), expectedToken = previous?.token;
    selecting.current=true;
    const change = async (propagateFailure = false) => {
      const action = async()=>{
        if (!open) opener.current=sourceOpener;
        setError("");setOpenFailed(false);setOpen(true);setBusy(true);
        try {
          const value = await verifyOnFailure(invoke<ImportSnapshot>("select_audio_import", { path }));
          accept(value);
          const current = snapshotRef.current;
          if (current?.phase === "idle") setOpen(false);
        }
        catch(cause){if (propagateFailure) throw cause; reportFailure(cause);}finally{setBusy(false);}
      };
      if (propagateFailure) await withConfirmedEdits(withSavedEdits, action); else await withSavedEdits(action);
    };
    try {
      if (open && editedInput(previous, inputRef.current)) await confirm({ opener: sourceOpener, title: "音声の選び直しを確認", target: previous?.fileName ?? title, confirmLabel: path ? "音声を変更する" : "ファイル選択へ進む", message: path ? "ドロップした音声に変更すると、現在の会議名・話者数の入力を破棄します。" : "音声を選び直すと、現在の会議名・話者数の入力を破棄します。ファイル選択をキャンセルすると、現在の音声と入力を保持します。", validate: () => JSON.stringify(inputRef.current) === expectedInput && snapshotRef.current?.token === expectedToken && !snapshotRef.current?.busy && !snapshotRef.current?.recordingBlocked, action: () => change(true), onError: reportFailure });
      else await change();
    } catch (cause) { if (mounted.current && !(cause instanceof SavedEditsCancelled)) setError(String(cause)); } finally { selecting.current=false; }
  };
  selectRef.current=select;
  const cancelNative=async(s:ImportSnapshot)=>{
    setBusy(true);setError("");
    try{accept(await verifyOnFailure(invoke<ImportSnapshot>("cancel_audio_import",{token:s.token!})));}finally{setBusy(false);}
  };
  const cancel=async()=>{
    const s=snapshotRef.current;if(!s?.token)return true;
    if (s.busy) return await confirm({ title: "進行中の取り込み取消を確認", target: s.fileName ?? `取り込み ${s.token}`, confirmLabel: "取り込みを取り消す", message: "進行中の取り込みを取り消します。未確定の取り込み物だけを整理し、元ファイルと保存済み会議は保持します。", validate: () => snapshotRef.current?.token === s.token && !snapshotRef.current?.saved, action: () => cancelNative(s), onError: reportFailure }) === "completed";
    try { await cancelNative(s); return true; } catch (cause) { reportFailure(cause); return false; }
  };
  const close=async()=>{
    if(snapshotRef.current?.busy||busy){setError("取り込みの取消・保存が完了してから閉じてください。");return;}
    const s = snapshotRef.current, expected = JSON.stringify(inputRef.current);
    const dismiss = async () => { if (s?.token && s.phase === "ready") await cancelNative(s); setOpen(false); };
    if (s && editedInput(s, inputRef.current)) await confirm({ title: "取り込み確認内容の破棄を確認", target: s.fileName ?? title, confirmLabel: "確認内容を破棄して閉じる", message: "会議名の確認内容を破棄して閉じます。この入力は復元できません。元ファイルは変更しません。", validate: () => JSON.stringify(inputRef.current) === expected && snapshotRef.current?.token === s.token && !snapshotRef.current?.busy && snapshotRef.current?.phase === "ready", action: dismiss, onError: reportFailure });
    else try { await dismiss(); } catch (cause) { reportFailure(cause); }
  };
  const start=async()=>{
    if(modelCleanupActive||!canStartImport(snapshot,title,recordingActive)||!snapshot?.token)return;
    await withSavedEdits(async()=>{setBusy(true);setError("");try{
      accept(await verifyOnFailure(invoke<ImportSnapshot>("start_audio_import",{request:{token:snapshot.token,title:title.trim()}})));
    }catch(cause){setError(String(cause));}finally{setBusy(false);}});
  };
  const disabled=busy||locked||confirm.pending||!!snapshot?.busy||recordingActive||!!snapshot?.recordingBlocked;
  return <>
    <ToastNotice scope="audio-import" type="result" eventId={`${snapshot?.token}:${snapshot?.phase}`} level="info" message={snapshot?.phase === "cancelled" && !snapshot.busy && !snapshot.errorMessage ? "音声の取り込みを取り消しました。元ファイルと保存済み会議は保持しています。" : ""} />
    <ToastNotice scope="audio-import" type="saved" eventId={snapshot?.saved?.id} message={snapshot?.phase === "saved" && snapshot.saved ? "音声を保存しました。文字起こしを進めます。" : ""} action={snapshot?.saved ? { kind: "open", label: "保存した会議を開く", disabled, run: async () => { const saved = snapshotRef.current?.saved; if (!disabled && saved) await openSaved(saved.meetingId); } } : undefined} />
    {visible&&actionsHost&&createPortal(<div className="import-entry">{showNewRecording&&<button type="button" disabled={!isTauri()||disabled} onClick={()=>void withSavedEdits(onNewRecording)}>新しい録音</button>}<ImportButton disabled={!isTauri()||disabled||modelCleanupActive} dragging={hover} onSelect={()=>void select(null)} /></div>,actionsHost)}
    {hover&&!disabled&&!modelCleanupActive&&!open&&overlayHost&&createPortal(<div className="audio-drop-overlay" role="status">
      <div className="audio-drop-card">
        <div className="audio-drop-icon" aria-hidden="true">
          <svg viewBox="0 0 64 64" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" focusable="false">
            <path d="M36 7H16a4 4 0 0 0-4 4v42a4 4 0 0 0 4 4h26a4 4 0 0 0 4-4V17L36 7Z" />
            <path d="M35 7v12h11M20 32v8m6-14v20m6-24v28m6-20v12" />
            <circle cx="49" cy="49" r="12" fill="var(--secondary-text)" stroke="var(--surface)" />
            <path d="M49 42v14m-5-5 5 5 5-5" stroke="var(--surface)" />
          </svg>
        </div>
        <h2>ここにドロップして<br />音声を取り込む</h2>
        <p className="audio-drop-description">音声ファイルを1件ドロップ</p>
        <p className="audio-drop-formats">WAV · MP3 · M4A · FLAC</p>
        <p className="audio-drop-note">ドロップ後に取り込み内容を確認できます</p>
      </div>
    </div>,overlayHost)}
    <IssueNotice scope="audio-import" type="operation" label="音声の取り込み" message={error||snapshot?.errorMessage} />
    {!open&&snapshot?.busy&&<button type="button" disabled={busy||snapshot.phase==="cancelling"} onClick={()=>void cancel()}>取り込みを取り消す</button>}
    {!open&&openFailed&&snapshot?.saved&&<button type="button" onClick={()=>void openSaved(snapshot.saved!.meetingId)}>保存した会議を開く</button>}
    <ScopedModal title="音声を取り込む" id="audio-import-dialog" ref={dialog} open={open} blocked={busy || !!snapshot?.busy} onDismiss={close} restoreReady={!busy && !snapshot?.busy} restoreTarget={() => opener.current} className="import-dialog" aria-labelledby="import-title">
      <div className="heading-with-info import-dialog-heading"><h2 id="import-title">音声を取り込む</h2><InfoPopover label="音声の取り込み"><p>動画の音声抽出は対応しません。</p><p>音声の保存後、全体設定で選んだモデルで文字起こしを進めます。話者分離は、会議詳細の「話者分離を実行」で行います。モデルが未導入でも音声は保持します。</p></InfoPopover></div><p>原本を変更せず管理領域へコピーし、解析用音声を作成します。参加者の同意を得た音声を使ってください。</p>
      {progress ? <OperationProgressBar progress={progress} /> : <p role="status">{(busy && readStatus) || (snapshot ? importLabel(snapshot.phase) : "音声を選択しています")}</p>}
      {snapshot?.info&&<dl className="import-info"><dt>ファイル名</dt><dd>{snapshot.fileName}</dd><dt>長さ</dt><dd>{formatElapsed(snapshot.info.durationUs/1000)}</dd><dt>形式</dt><dd>{snapshot.info.detectedFormat.toUpperCase()} · {snapshot.info.codec.toUpperCase()} · {snapshot.info.sampleRate.toLocaleString()} Hz · {snapshot.info.channels} ch</dd><dt>原本</dt><dd>{bytesLabel(snapshot.sourceBytes)}</dd><dt>保存に必要な容量</dt><dd>{bytesLabel(snapshot.requiredBytes)}（中間音声と余裕を含む）</dd><dt>保存先の空き容量</dt><dd>{bytesLabel(snapshot.availableBytes)}</dd></dl>}

      {openFailed&&snapshot?.saved&&<button type="button" onClick={()=>void openSaved(snapshot.saved!.meetingId)}>保存した会議を開く</button>}
      <fieldset disabled={disabled||!!snapshot?.saved}><label><span className="import-field-label">会議名</span><input value={title} maxLength={200} onChange={e=>setTitle(e.target.value)}/></label>
      </fieldset>
      <div className="analysis-actions"><button type="button" disabled={disabled||modelCleanupActive||!canStartImport(snapshot,title,recordingActive)} onClick={()=>void start()}>取り込む</button><button type="button" className="small-secondary" disabled={disabled||modelCleanupActive} onClick={()=>void select(null)}>音声を選び直す</button>{snapshot?.busy&&<button type="button" className="stop-button" disabled={busy||snapshot.phase==="cancelling"} onClick={()=>void cancel()}>取り込みを取り消す</button>}<IconButton label="閉じる" icon="close" type="button" className="small-secondary" disabled={busy||!!snapshot?.busy} data-dialog-cancel onClick={()=>void close()} /></div>
    </ScopedModal>
  </>;
}
