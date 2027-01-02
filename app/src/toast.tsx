import { Children, isValidElement, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from "react";
import { Toaster, toast as sonnerToast } from "sonner";
import { createPortal } from "react-dom";
import { notificationCapacity, notificationPresenterId, presentationId, presentationStamp, removedPresentationIds, stackCardExposed } from "./toast-presentation";
import { InfoPopover } from "./info-popover";
import { ActionIcon } from "./action-icon";
import { topOpenModal } from "./modal-state";
import { ToastController, toastKey, type Toast, type ToastAction, type ToastLevel } from "./toast-state";
import { displayNativePathsInText } from "./native-path";

// Sonner shows new events; the menu retains their history separately.
export const toasts = new ToastController();
// 配列を描画のたびに作ると、sonner が keydown の監視を毎回張り直す。
const noHotkey: string[] = [];
const labels: Record<ToastLevel, string> = { success: "成功", info: "情報", warning: "注意", error: "エラー" };
const icons: Record<ToastLevel, string> = { success: "✓", info: "ⓘ", warning: "⚠", error: "!" };

/** An event notification, not operation state. Clearing it never clears an error
 * or submits a command. Only the originating controller can resolve a problem. */
export function ToastNotice({ scope, type, message, details, level = "success", important, onClose, onRendered, action, eventId, replaceEventHistory = false, meetingId, historyOnly = false, clearHistoryOnResolve = false }: { scope: string; type: string; message: string | null | undefined; details?: string; level?: ToastLevel; important?: boolean; onClose?: () => void; onRendered?:()=>void; action?: ToastAction; eventId?: string; replaceEventHistory?: boolean; meetingId?: string; historyOnly?: boolean; clearHistoryOnResolve?:boolean }) {
  const key = toastKey(scope, type), latest = useRef({ onClose, onRendered, action });
  const priorKey = useRef(key);
  latest.current = { onClose, onRendered, action };
  useLayoutEffect(() => {
    let active = true;
    const run = async () => { const current = latest.current.action; if (active && current && !current.disabled) await current.run(); };
    if (message) (historyOnly ? toasts.record.bind(toasts) : toasts.show.bind(toasts))({ key, message, details, historyOnly, level, important, eventId, replaceEventHistory, meetingId, onClose: () => { if (active) latest.current.onClose?.(); }, onRendered:()=>{if(active)latest.current.onRendered?.();}, action: action ? { ...action, run } : undefined });
    else if(clearHistoryOnResolve)toasts.forget(key);else toasts.resolve(key);
    // 範囲が変わると、前の範囲の通知を消せるのはここだけになる。文言が続いていても残さない。
    if (priorKey.current !== key) toasts.resolve(priorKey.current);
    priorKey.current = key;
    return () => { active = false; toasts.detachAction(key, run); };
  }, [key, message, details, level, important, eventId, replaceEventHistory, action?.kind, action?.label, action?.disabled, meetingId, historyOnly, clearHistoryOnResolve]);
  useEffect(()=>()=>{if(historyOnly&&clearHistoryOnResolve)toasts.forget(key);},[key,historyOnly,clearHistoryOnResolve]);
  return null;
}

export function IssueNotice({ scope, type, message, label, action, historyOnly }: { scope: string; type: string; message: string | null | undefined; label: string; action?: ToastAction; historyOnly?: boolean }) {
  return <ToastNotice scope={scope} type={type} message={message ? `${label}: ${message}` : ""} level="error" action={action} historyOnly={historyOnly} />;
}

/** Operation failures share one notification presenter, including inside a
 * modal. Explanations and user-opened diagnostics remain ordinary content. */
export function ErrorNotice({ scope, type, active = true, children }: { scope: string; type: string; active?: boolean; children: ReactNode }) {
  const text = (value: ReactNode): string => Children.toArray(value).map(child =>
    typeof child === "string" || typeof child === "number" ? String(child)
      : isValidElement<{ children?: ReactNode }>(child) ? text(child.props.children) : ""
  ).join("");
  return <ToastNotice scope={scope} type={type} level="error" message={active ? text(children) : ""} />;
}

export function NotificationList({ visible, onOpen, locked=false }: { visible: boolean; onOpen?:(meetingId:string)=>Promise<void>;locked?:boolean }) {
  const history = useSyncExternalStore(toasts.subscribe, toasts.getHistorySnapshot);
  useSyncExternalStore(toasts.subscribe, toasts.getSnapshot);
  const restore = useRef(() => document.querySelector<HTMLButtonElement>('.notifications-popover:popover-open [data-notification-close]')?.focus({ preventScroll: true })).current;
  return visible ? <section className="notification-list" aria-label="通知一覧の内容">
    {history.length===0?<p className="notification-empty">通知はありません。</p>:<div className="notification-rows">{history.map(notice=><NotificationHistoryRow key={notice.id} notice={notice} active={toasts.isActive(notice.key,notice.id)} onOpen={onOpen} locked={locked} restoreFocus={restore}/>)}</div>}
  </section>:null;
}
function NotificationHistoryRow({notice,active,onOpen,locked,restoreFocus}:{notice:Toast;active:boolean;onOpen?: (meetingId:string)=>Promise<void>;locked:boolean;restoreFocus:()=>void}){
  const element=useRef<HTMLElement>(null);
  useEffect(()=>{
    if(!active)return;
    const check=()=>{if(noticeElementVisible(element.current))toasts.markRendered(notice.key,notice.id,true);};
    const timer=window.setInterval(check,250);check();return()=>clearInterval(timer);
  },[active,notice.key,notice.id]);
  const action=notice.action;
  return <section ref={element} className={`toast-card toast-${notice.level}`} data-history-id={notice.id}>
    <span className="toast-icon" aria-hidden="true">{icons[notice.level]}</span>
    <div className="toast-body"><p><span className="toast-label">{labels[notice.level]}： </span>{displayNativePathsInText(notice.message)}</p>
      {notice.details && <p className="toast-details">{displayNativePathsInText(notice.details)}</p>}
      {notice.meetingId&&onOpen?<button type="button" className="small-secondary" data-screen-navigation disabled={locked} onClick={()=>void onOpen(notice.meetingId!)}>会議を開く</button>:(active||notice.historyOnly)&&action?<button type="button" className="small-secondary" data-screen-navigation={action.kind === "open" || undefined} disabled={action.disabled||notice.actionBusy||locked} onClick={()=>void toasts.act(notice.key,notice.id,true).catch(cause=>toasts.show({key:toastKey(notice.key,"action-failed"),level:"error",message:String(cause)}))}>{notice.actionBusy?"実行中":action.label}</button>:null}
    </div>
    <button type="button" className="icon-button small-secondary" aria-label={`${labels[notice.level]}通知を削除`} title="通知を削除" disabled={notice.actionBusy} onClick={()=>{if(noticeElementVisible(element.current))toasts.markRendered(notice.key,notice.id,true);restoreFocus();toasts.removeHistory(notice.id);}}><ActionIcon name="trash"/></button>
  </section>;
}

function ToastCard({ toast, restoreFocus, pendingCount }: { toast: Toast; restoreFocus: () => void; pendingCount: number }) {
  const element = useRef<HTMLElement>(null);
  useEffect(()=>{
    let disposed=false,frame=0,timer=0;
    const check=()=>{if(disposed)return;frame=requestAnimationFrame(()=>{frame=requestAnimationFrame(()=>{if(disposed)return;const visible=noticeElementVisible(element.current);toasts.pause(toast.key,"clipped",!visible,toast.id);if(visible)toasts.markRendered(toast.key,toast.id);timer=window.setTimeout(check,250);});});};
    check();return()=>{disposed=true;cancelAnimationFrame(frame);clearTimeout(timer);toasts.pause(toast.key,"clipped",false,toast.id);};
  },[toast.key,toast.id]);
  useLayoutEffect(() => {
    const card = element.current;
    return () => { if (card?.contains(document.activeElement)) restoreFocus(); };
  }, [restoreFocus]);
  // Disabling/removing a focused action can blur without a React focusout on
  // some WebViews. Reconcile after the DOM commit so expiry cannot stay stuck.
  useEffect(() => { toasts.pause(toast.key, "focus", !!element.current?.contains(document.activeElement)); }, [toast.key, toast.id, toast.actionBusy, toast.action?.disabled, toast.action?.label]);
  return <section ref={element} className={`toast-card toast-${toast.level}`} data-toast-id={toast.id}
    onPointerEnter={() => toasts.pause(toast.key, "hover", true)} onPointerLeave={() => toasts.pause(toast.key, "hover", false)}
    onFocus={event => event.stopPropagation()} onBlur={event => event.stopPropagation()} onFocusCapture={() => toasts.pause(toast.key, "focus", true)} onBlurCapture={event => { if (!event.currentTarget.contains(event.relatedTarget)) toasts.pause(toast.key, "focus", false); }}>
    <span className="toast-icon" aria-hidden="true">{icons[toast.level]}</span>
    <div className="toast-body"><p role={toast.important ? "alert" : "status"} aria-atomic="true"><span className="toast-label">{labels[toast.level]}： </span>{displayNativePathsInText(toast.message)}</p>
      {toast.details && <p className="toast-details">{displayNativePathsInText(toast.details)}</p>}
      {toast.action && <button type="button" className="small-secondary" data-screen-navigation={toast.action.kind === "open" || undefined} disabled={toast.action.disabled || toast.actionBusy} onClick={() => { void toasts.act(toast.key, toast.id).catch(cause => toasts.show({ key: toastKey(toast.key, "action-failed"), level: "error", message: `通知の操作を完了できませんでした: ${String(cause)}` })).finally(() => { if (document.activeElement === document.body) restoreFocus(); }); }}>{toast.actionBusy ? "実行中" : toast.action.label}</button>}
    </div>
    <InfoPopover label={`${labels[toast.level]}通知の詳細`}>{displayNativePathsInText(toast.message)}{toast.details && <p className="toast-details">{displayNativePathsInText(toast.details)}</p>}{pendingCount > 0 ? `（ほか ${pendingCount} 件の通知が待機しています）` : ""}</InfoPopover>
    <button type="button" className="toast-close icon-button" aria-label={`${labels[toast.level]}通知を閉じる`} title="通知を閉じる" onClick={() => {if(noticeElementVisible(element.current))toasts.markRendered(toast.key,toast.id);if(element.current?.contains(document.activeElement))restoreFocus();toasts.dismiss(toast.key, toast.id);}}><ActionIcon name="close" /></button>
  </section>;
}
export function noticeElementVisible(element:HTMLElement|null){
  if(!element?.isConnected||document.hidden||element.closest("[hidden], [inert]")||!element.getClientRects().length)return false;
  const modal=topOpenModal(); if(modal&&!modal.contains(element))return false;
  const r=element.getBoundingClientRect();
  if(r.width<=0||r.height<=0||r.top<0||r.left<0||r.bottom>innerHeight||r.right>innerWidth)return false;
  let fixed = false;
  for(let node:HTMLElement|null=element;node;node=node.parentElement){
    if(node.hasAttribute("data-sonner-toast") && !stackCardExposed(node.dataset))return false;
    const style=getComputedStyle(node);
    if(style.visibility!=="visible"||style.display==="none"||Number(style.opacity)===0)return false;
    if(style.position==="fixed")fixed=true;
    if(node!==element&&!fixed){const bounds=node.getBoundingClientRect();
      if(["hidden","clip","scroll","auto"].includes(style.overflowX)&&(r.left<bounds.left||r.right>bounds.right))return false;
      if(["hidden","clip","scroll","auto"].includes(style.overflowY)&&(r.top<bounds.top||r.bottom>bounds.bottom))return false;
    }
  }
  return true;
}

export function ToastHost({ docked = false }: { docked?: boolean }) {
  const anchor = useRef<HTMLSpanElement>(null);
  const [container] = useState(() => { const node = document.createElement("div"); node.style.display = "contents"; return node; });
  const notices = useSyncExternalStore(toasts.subscribe, toasts.getSnapshot);
  const [focused, setFocused] = useState(false);
  const [top, setTop] = useState(76);
  const [right, setRight] = useState(16);
  const measured = useRef({ width: 0, height: 116 });
  const presented = useRef(new Set<string>()), reading = useRef({ hover: false, focus: false });
  const content = useRef(new Map<string, string>());
  const host = useRef<HTMLElement>(null), previous = useRef<HTMLElement | null>(null), restore = useRef(() => {});
  restore.current = () => {
    const target = previous.current;
    const modal = topOpenModal();
    if (target?.isConnected && !target.matches(":disabled") && target.getClientRects().length && !target.closest("[hidden], [inert], dialog:not([open])") && (!modal || modal.contains(target))) target.focus({ preventScroll: true });
  };
  const stableRestore = useRef(() => restore.current()).current;
  useLayoutEffect(() => {
    // A native modal makes the workspace inert, regardless of z-index. Keep
    // the single presenter in its active boundary, without resetting notices.
    const place = () => {
      const destination = topOpenModal() ?? anchor.current;
      if (destination && container.parentElement !== destination) destination.append(container);
    };
    place();
    const observer = new MutationObserver(place);
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] });
    return () => { observer.disconnect(); container.remove(); };
  }, [container]);
  const pauseStack = (reason: "hover" | "focus", paused: boolean) => {
    reading.current[reason] = paused;
    for (const toast of toasts.getSnapshot()) toasts.pause(toast.key, `stack-${reason}`, paused, toast.id);
  };
  useEffect(() => {
    for (const id of removedPresentationIds(presented.current, notices)) {
      const card = host.current?.querySelector(`[data-toast-id="${id.replace("mon-notice-", "")}"]`);
      if (card?.contains(document.activeElement)) stableRestore();
      sonnerToast.dismiss(id);
      content.current.delete(id);
    }
    presented.current = new Set(notices.map(toast => presentationId(toast.id)));
    // Sonner prepends new notices; present the highest-priority entry last.
    for (const toast of [...notices].reverse()) {
      for (const reason of ["hover", "focus"] as const) toasts.pause(toast.key, `stack-${reason}`, reading.current[reason], toast.id);
      const id = presentationId(toast.id), stamp = presentationStamp(toast, toasts.pendingCount);
      if (content.current.get(id) === stamp) continue;
      content.current.set(id, stamp);
      sonnerToast.custom(() => <ToastCard key={toast.id} toast={toast} restoreFocus={stableRestore} pendingCount={toasts.pendingCount} />, {
        id, toasterId: notificationPresenterId,
        duration: Infinity, dismissible: false,
      });
    }
  }, [notices, stableRestore]);
  useEffect(() => () => {
    for (const id of presented.current) sonnerToast.dismiss(id);
    presented.current.clear();
    content.current.clear();
    for (const toast of toasts.getSnapshot()) for (const reason of ["hover", "focus"] as const) toasts.pause(toast.key, `stack-${reason}`, false, toast.id);
    toasts.setVisibleLimit(3);
  }, []);
  useEffect(() => {
    const fit = () => {
      const headerBottom = anchor.current?.closest('.topbar')?.getBoundingClientRect().bottom ?? 64;
      const progress = anchor.current?.closest('.main-column')?.querySelector('.common-operation-progress')?.getBoundingClientRect();
      const progressBottom = progress?.bottom ?? 0;
      const top = Math.ceil(Math.max(headerBottom, progressBottom)) + 12;
      setTop(top);
      // Share the progress panel's right edge: centred on the bell, 44px wide (style.css), so 22px past the bell's centre.
      const bell = anchor.current?.closest('.topbar')?.querySelector('.header-notification-button')?.getBoundingClientRect();
      const edge = progress ? progress.right : bell ? bell.left + bell.width / 2 + 22 : innerWidth - 16;
      setRight(Math.max(0, Math.round(innerWidth - edge)));
      const player = document.querySelector<HTMLElement>('.meeting-playback-dock:not([hidden]), .toast-fixture-player');
      const bottom = Math.min(innerHeight - 12, player?.getBoundingClientRect().top ? player.getBoundingClientRect().top - 12 : innerHeight - 12);
      // Retain the largest measurement at this width. Otherwise evicting a tall
      // queued card could immediately increase capacity and reinsert it forever.
      if (measured.current.width !== innerWidth) measured.current = { width: innerWidth, height: 116 };
      const cardHeight = Math.max(measured.current.height, ...Array.from(host.current?.querySelectorAll<HTMLElement>('.toast-card') ?? [], card => card.offsetHeight));
      measured.current.height = cardHeight;
      toasts.setVisibleLimit(notificationCapacity(bottom - top, cardHeight));
    };
    fit(); window.addEventListener("resize", fit);
    const observer = new ResizeObserver(fit);
    const column = anchor.current?.closest('.main-column'); if (column) observer.observe(column);
    let progress: Element | null = null;
    const observeProgress = () => {
      const next = column?.querySelector('.common-operation-progress') ?? null;
      if (next !== progress) { if (progress) observer.unobserve(progress); progress = next; if (progress) observer.observe(progress); }
      fit();
    };
    observeProgress();
    const layoutChanges = new MutationObserver(observeProgress); if (column) layoutChanges.observe(column, { childList: true, subtree: true });
    const player = document.querySelector('.meeting-playback-dock, .toast-fixture-player'); if (player) observer.observe(player);
    return () => { window.removeEventListener("resize", fit); observer.disconnect(); layoutChanges.disconnect(); };
  }, []);
  useEffect(() => {
    const focus = (event: FocusEvent) => {
      if (event.target instanceof HTMLElement && !host.current?.contains(event.target)) {
        previous.current = event.target;
        setFocused(false); pauseStack("focus", false);
      }
    };
    if (document.activeElement instanceof HTMLElement) previous.current = document.activeElement;
    const visibility = () => toasts.pauseAll("hidden", document.hidden);
    const hover = (event: PointerEvent) => {
      // WebKit can retain :hover on a display:contents ancestor after a
      // modal closes. The actual pointer path must release that stale pause.
      const hovered = !!host.current && event.composedPath().includes(host.current);
      if (reading.current.hover !== hovered) pauseStack("hover", hovered);
    };
    const modal = () => {
      const modal = topOpenModal();
      const covered = !!modal && !modal.contains(host.current);
      toasts.pauseAll("modal", covered);
      // Removing a hovered card or opening a native modal can suppress
      // pointerleave. Do not carry that old pause into the next notification.
      if (covered && reading.current.hover) pauseStack("hover", false);
    };
    const shortcut = (event: KeyboardEvent) => {
      if (!event.altKey || event.ctrlKey || event.metaKey || event.code !== "KeyT" || event.isComposing || document.hidden || topOpenModal() && !topOpenModal()!.contains(host.current)) return;
      const target = host.current?.querySelector<HTMLButtonElement>('[data-sonner-toast][data-front=true]:not([data-removed=true]) button:not(:disabled)');
      if (target) { event.preventDefault(); target.focus({ preventScroll: true }); }
    };
    const observer = new MutationObserver(modal); observer.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["open"], childList: true });
    visibility(); modal(); document.addEventListener("visibilitychange", visibility); document.addEventListener("focusin", focus, true); document.addEventListener("pointermove", hover, true); document.addEventListener("keydown", shortcut);
    return () => { observer.disconnect(); document.removeEventListener("visibilitychange", visibility); document.removeEventListener("focusin", focus, true); document.removeEventListener("pointermove", hover, true); document.removeEventListener("keydown", shortcut); toasts.pauseAll("hidden", false); toasts.pauseAll("modal", false); };
  }, []);
  return <><span ref={anchor} style={{ display: "contents" }} />{createPortal(<aside ref={host} className="toast-host" data-docked={docked} data-pending-count={toasts.pendingCount} aria-label="通知"
    onPointerEnter={() => pauseStack("hover", true)} onPointerLeave={() => pauseStack("hover", false)}
    onFocusCapture={() => { setFocused(true); pauseStack("focus", true); }}
    onBlurCapture={event => { if (!event.currentTarget.contains(event.relatedTarget)) { setFocused(false); pauseStack("focus", false); } }}>
    <Toaster id={notificationPresenterId} position="top-right" visibleToasts={3} gap={12}
      expand={focused} hotkey={noHotkey}
      customAriaLabel="通知（Option + Tで移動）" className="mon-notification-stack"
      offset={{ top: `${top}px`, right: `${right}px` }} mobileOffset={{ top: `${top}px`, right: `${right}px` }}
      style={{ "--width": "min(380px, calc(100vw - 96px))", "--mon-toast-right": `${right}px` } as CSSProperties} />
  </aside>, container)}</>;
}
