import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { bulkNotStartedNote, type BulkKind, type BulkRunResult, type BulkTarget } from "./bulk-deletion";
import { bulkSummary, selectAllVisible, type BulkRowInfo } from "./meeting-bulk-state";
import { CommonModal } from "./common-modal";
import { invoke, isTauri } from "./ipc.ts";
import { parseMeetingDeletionAvailability, type MeetingDeletionAvailability } from "./meeting-deletion-availability";
import { ToastNotice } from "./toast";
import "./meeting-bulk-selection.css";

export type { BulkRowInfo } from "./meeting-bulk-state";
/** 会議一覧の複数選択に必要な、削除の仕組み側の入口。 */
export interface MeetingBulkActions {
  /** 検索で隠れた会議を含む、すべての会議。 */
  rows: readonly BulkRowInfo[];
  /** 始められない理由（ほかの操作中など）。始められるなら null。 */
  gate: (kind: BulkKind) => string | null;
  run: (kind: BulkKind, targets: readonly BulkTarget[], progress: (done: number) => void, signal: AbortSignal) => Promise<BulkRunResult>;
}

type Stage =
  | { phase: "confirm"; kind: BulkKind }
  | { phase: "running"; kind: BulkKind; done: number; total: number; stopping: boolean }
  | { phase: "result"; kind: BulkKind; total: number; result: BulkRunResult };

const noRows = new Map<string, MeetingDeletionAvailability>();

export function useMeetingBulkSelection({ actions, visibleIds, hidden }: { actions: MeetingBulkActions; visibleIds: readonly string[]; hidden: boolean }) {
  const { rows } = actions;
  const [selecting, setSelecting] = useState(false);
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [stage, setStage] = useState<Stage | null>(null);
  const [done, setDone] = useState<{ id: number; message: string } | null>(null);
  const [availability, setAvailability] = useState<{ rows: Map<string, MeetingDeletionAvailability>; error: string; generation: string }>({ rows: noRows, error: "", generation: "" });
  const [rechecks, setRechecks] = useState(0);
  const recheck = () => setRechecks(count => count + 1);
  const latest = useRef(actions); latest.current = actions;
  const abort = useRef<AbortController | null>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const noteId = useId();
  const running = stage?.phase === "running";
  const visible = useMemo(() => new Set(visibleIds), [visibleIds]);
  const byId = useMemo(() => new Map(rows.map(row => [row.id, row])), [rows]);
  // 削除できるかは、見えている会議と、選んだ会議だけを確かめる。
  const ids = useMemo(() => rows.filter(row => visible.has(row.id) || selected.has(row.id)).map(row => row.id), [rows, visible, selected]);
  const key = useMemo(() => JSON.stringify(ids), [ids]);
  // 確かめた結果は、会議の一覧が変わるか recheck するまで使い回し、まだ結果のない会議だけを問い合わせる。
  // recheck は、選択の開始、画面に戻ったとき、会議の画面を開いたとき、一括の処理の後、再確認で行う。
  const generation = useMemo(() => JSON.stringify([rechecks, rows.map(row => [row.id, row.hasAudio])]), [rechecks, rows]);
  const checked = availability.generation === generation && !availability.error ? availability.rows : noRows;

  useEffect(() => {
    if (!selecting) return;
    window.addEventListener("focus", recheck);
    return () => window.removeEventListener("focus", recheck);
  }, [selecting]);
  useEffect(() => { if (hidden) recheck(); }, [hidden]);
  useEffect(() => {
    if (!selecting || running || hidden || !isTauri()) return;
    const missing = ids.filter(id => !checked.has(id));
    if (missing.length === 0) return;
    let disposed = false;
    void invoke("get_meeting_deletion_availability", { meetingIds: missing }).then(value => {
      const parsed = parseMeetingDeletionAvailability(value, missing);
      if (!disposed) setAvailability({ rows: new Map([...checked, ...parsed.map(row => [row.meetingId, row] as const)]), error: "", generation });
    }).catch(cause => { if (!disposed) setAvailability({ rows: noRows, error: `削除できる状態を確認できません：${String(cause)}`, generation }); });
    return () => { disposed = true; };
  }, [selecting, running, hidden, key, generation]);

  // 一覧が変わった直後は、読み直しが終わるまで前回の結果を使う（選択が一瞬外れて見えないように）。
  const reasonOf = (id: string): string | null => {
    if (availability.error) return "削除できる状態を確認できないため、選べません。";
    const row = availability.rows.get(id);
    if (!row) return "削除できる状態か確認しています。";
    return row.blockers.length ? row.blockers.map(blocker => blocker.reason).join(" ") : null;
  };
  const hasAudio = (id: string) => !!byId.get(id)?.hasAudio && availability.rows.get(id)?.audioDeleted !== true;
  const audioNote = (id: string): string | null => {
    if (byId.get(id)?.hasAudio === false) return "音声がありません。音声のみ削除の対象外です。";
    if (availability.rows.get(id)?.audioDeleted === true) return "音声は削除済みです。音声のみ削除の対象外です。";
    return null;
  };
  const summary = useMemo(() => bulkSummary({ rows, visible, selected, reason: reasonOf, hasAudio }), [rows, visible, selected, availability]);
  const selectable = useMemo(() => rows.filter(row => visible.has(row.id) && reasonOf(row.id) === null), [rows, visible, availability]);
  const allOn = selectable.length > 0 && selectable.every(row => selected.has(row.id));
  const someOn = selectable.some(row => selected.has(row.id));
  const gateOf = (kind: BulkKind) => actions.gate(kind);

  const exit = () => { setSelecting(false); setSelected(new Set()); setStage(null); queueMicrotask(() => toggle.current?.focus()); };
  const begin = () => { setSelecting(true); setSelected(new Set()); setDone(null); recheck(); };
  const setOne = (id: string, on: boolean) => setSelected(previous => { const next = new Set(previous); if (on) next.add(id); else next.delete(id); return next; });
  const setAll = (on: boolean) => setSelected(previous => selectAllVisible(previous, rows, visible, reasonOf, on));
  const targets = (kind: BulkKind) => kind === "delete" ? summary.chosen : summary.audioTargets;
  const open = (kind: BulkKind) => { if (targets(kind).length) setStage({ phase: "confirm", kind }); };

  const start = async (kind: BulkKind) => {
    const items = targets(kind).map(({ id, title }) => ({ id, title }));
    if (items.length === 0) return;
    const controller = abort.current = new AbortController();
    setStage({ phase: "running", kind, done: 0, total: items.length, stopping: false });
    let result: BulkRunResult;
    try {
      result = await latest.current.run(kind, items, count => setStage(now => now?.phase === "running" ? { ...now, done: count } : now), controller.signal);
    } catch (cause) {
      result = { succeeded: [], failures: [], notStarted: items, stoppedReason: String(cause) };
    }
    recheck();
    if (result.failures.length === 0 && result.notStarted.length === 0) {
      setDone({ id: Date.now(), message: kind === "delete" ? `${items.length}件の会議を削除しました。この操作は取り消せません。` : `${items.length}件の会議の音声だけを削除しました。文字起こし・議事録・下書きは保持しています。` });
      exit();
    } else {
      // 失敗した会議と始めなかった会議は、選んだままにして、もう一度実行できるようにする。
      const finished = new Set(result.succeeded.map(item => item.id));
      setSelected(previous => new Set([...previous].filter(id => !finished.has(id) && byId.has(id))));
      setStage({ phase: "result", kind, total: items.length, result });
    }
  };
  const stop = () => { abort.current?.abort(); setStage(now => now?.phase === "running" ? { ...now, stopping: true } : now); };
  const close = () => { if (stage?.phase !== "running") setStage(null); };
  // Esc は、ダイアログやメニューが使わなかったときだけ、選択を終える。WebKit はボタンを押しても
  // フォーカスが移らないため、一覧の中ではなく文書全体で受ける。
  const leave = useRef(exit); leave.current = exit;
  useEffect(() => {
    if (!selecting || stage) return;
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
      if (document.querySelector("dialog[open], :popover-open") || !toggle.current?.isConnected || toggle.current.closest("[hidden]")) return;
      event.preventDefault(); leave.current();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [selecting, !!stage]);
  const retry = () => { setAvailability(now => ({ ...now, error: "" })); recheck(); };

  return { selecting, selected, stage, done, toggle, noteId, error: availability.error, retry, begin, exit, reasonOf, audioNote, setOne, setAll,
    allOn, someOn, selectableCount: selectable.length, summary, gateOf, targets, open, start, stop, close };
}
export type MeetingBulkSelection = ReturnType<typeof useMeetingBulkSelection>;

/** 選択の表示を始める・終えるボタン。 */
export function BulkToggle({ bulk, disabled }: { bulk: MeetingBulkSelection; disabled: boolean }) {
  return <button ref={bulk.toggle} type="button" className="small-secondary bulk-toggle" disabled={disabled} onClick={() => bulk.selecting ? bulk.exit() : bulk.begin()}>{bulk.selecting ? "選択をやめる" : "選択"}</button>;
}

/** 一覧の上の件数と操作。何も選んでいなくても高さを確保し、位置が動かないようにする。 */
export function BulkBar({ bulk, disabled }: { bulk: MeetingBulkSelection; disabled: boolean }) {
  const { summary } = bulk, n = summary.chosen.length;
  const deleteGate = bulk.gateOf("delete"), audioGate = bulk.gateOf("audio");
  const note = deleteGate ?? audioGate ?? summary.audioReason;
  return <div className="bulk-bar" role="group" aria-label="選択した会議の操作">
    <p className="bulk-bar-count" role="status">{n > 0 ? <><strong>{n}件</strong>を選択中{summary.hidden > 0 && `（うち${summary.hidden}件は検索で非表示）`}</> : "削除する会議を選んでください。"}</p>
    {n > 0 && <div className="bulk-bar-actions">
      <button type="button" className="secondary" disabled={disabled || !!audioGate || summary.audioTargets.length === 0} aria-describedby={audioGate ?? summary.audioReason ? bulk.noteId : undefined} onClick={() => bulk.open("audio")}>音声のみ削除</button>
      <button type="button" className="stop-button" disabled={disabled || !!deleteGate} aria-describedby={deleteGate ? bulk.noteId : undefined} onClick={() => bulk.open("delete")}>削除</button>
    </div>}
    {bulk.error && <p className="bulk-bar-note bulk-bar-error" role="alert">{bulk.error}<button type="button" className="small-secondary" onClick={bulk.retry}>削除可否を再確認</button></p>}
    {n > 0 && note && <p className="bulk-bar-note" id={bulk.noteId}>{note}</p>}
  </div>;
}

export function BulkCheckbox({ bulk, id, title, describedBy }: { bulk: MeetingBulkSelection; id: string; title: string; describedBy?: string }) {
  const reason = bulk.reasonOf(id);
  return <label className="bulk-check"><input type="checkbox" checked={bulk.selected.has(id) && !reason} disabled={!!reason} aria-label={`${title}を選択`} aria-describedby={describedBy} onChange={event => bulk.setOne(id, event.target.checked)} /></label>;
}

export function BulkSelectAll({ bulk }: { bulk: MeetingBulkSelection }) {
  const input = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => { if (input.current) input.current.indeterminate = bulk.someOn && !bulk.allOn; });
  return <label className="bulk-all"><input ref={input} type="checkbox" checked={bulk.allOn} disabled={bulk.selectableCount === 0} onChange={event => bulk.setAll(event.target.checked)} aria-describedby={`${bulk.noteId}-all`} /><span>すべて選択</span><span id={`${bulk.noteId}-all`} className="sr-only">選べる会議 {bulk.selectableCount}件をすべて選びます。</span></label>;
}

const verb = (kind: BulkKind) => kind === "delete" ? "削除" : "音声のみ削除";

/** 選んだ会議への確認は1回。処理中の進み具合と、終わったあとの結果もここに出す。 */
export function BulkDialog({ bulk }: { bulk: MeetingBulkSelection }) {
  const stage = bulk.stage;
  const kind = stage?.kind ?? "delete";
  const targets = stage?.phase === "confirm" ? bulk.targets(kind) : [];
  const titleId = "bulk-dialog-title";
  return <>
    <ToastNotice scope="deletion" type="bulk-result" eventId={bulk.done ? String(bulk.done.id) : ""} message={bulk.done?.message ?? ""} />
    <CommonModal portal hideDismissButton open={!!stage} blocked={stage?.phase === "running"} onDismiss={bulk.close} restoreTarget={() => bulk.toggle.current} className="import-dialog data-dialog deletion-dialog bulk-dialog" aria-labelledby={titleId}>
      {stage?.phase === "confirm" && <>
        <h2 id={titleId} tabIndex={-1}>{kind === "delete" ? `${targets.length}件の会議を削除` : `${targets.length}件の音声だけを削除`}</h2>
        {kind === "delete"
          ? <><p>次の会議の音声・文字起こし・議事録などを完全に削除します。この操作は取り消せません。</p><p>ボイス登録用に保存した音声と声の特徴量は残ります。</p></>
          : <p>音声は復元できません。文字起こし・議事録・下書きは保持します。ボイス登録用に保存した音声と声の特徴量も残ります。</p>}
        <ul className="bulk-target-list" aria-label={kind === "delete" ? "削除する会議" : "音声を削除する会議"} tabIndex={0}>{targets.map(item => <li key={item.id}>{item.title}</li>)}</ul>
        <div className="analysis-actions">
          <button type="button" className="secondary" data-dialog-cancel onClick={bulk.close}>キャンセル</button>
          <button type="button" className="stop-button" onClick={() => void bulk.start(kind)}>{verb(kind)}（{targets.length}件）</button>
        </div>
      </>}
      {stage?.phase === "running" && <>
        <h2 id={titleId} tabIndex={-1}>{kind === "delete" ? "会議を削除しています" : "音声を削除しています"}</h2>
        <p role="status">{stage.total}件中{stage.done}件を処理しました。{stage.stopping && "いまの会議の処理が終わったら止めます。残りは始めません。"}</p>
        <progress className="bulk-progress" max={stage.total} value={stage.done} aria-label={`${verb(kind)}の進み具合`} />
        <p className="bulk-hint">処理が終わるまで、アプリを終了せずにお待ちください。</p>
        <div className="analysis-actions">
          <button type="button" className="secondary" data-dialog-cancel disabled={stage.stopping} onClick={bulk.stop}>残りを中止</button>
        </div>
      </>}
      {stage?.phase === "result" && <BulkResult stage={stage} onClose={bulk.close} titleId={titleId} />}
    </CommonModal>
  </>;
}

function BulkResult({ stage, onClose, titleId }: { stage: Extract<Stage, { phase: "result" }>; onClose: () => void; titleId: string }) {
  const { result, kind, total } = stage, failed = result.failures.length;
  const heading = failed > 0 ? `${failed}件を処理できませんでした` : result.stoppedReason ? (result.succeeded.length === 0 ? "処理を始められませんでした" : "処理を途中で止めました") : "処理を中止しました";
  const note = bulkNotStartedNote(result);
  return <>
    <h2 id={titleId} tabIndex={-1}>{heading}</h2>
    <p role="alert">{total}件中{result.succeeded.length}件の{verb(kind)}が完了しました。{failed > 0 && "次の会議は処理できなかったため、そのまま残っています。"}{note}</p>
    {failed === 0 && result.stoppedReason && <p className="bulk-failure-reason">{result.stoppedReason}</p>}
    {failed > 0 && <ul className="bulk-failure-list" aria-label="処理できなかった会議" tabIndex={0}>{result.failures.map(failure => <li key={failure.id}><strong>{failure.title}</strong><span>{failure.reason}</span></li>)}</ul>}
    <p className="bulk-hint">処理できなかった会議と、始めなかった会議は、選択したままにしています。原因を確認してからもう一度実行できます。</p>
    <div className="analysis-actions"><button type="button" className="secondary" data-dialog-cancel onClick={onClose}>閉じる</button></div>
  </>;
}
