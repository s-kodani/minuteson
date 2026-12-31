import { transcriptCopyText, writeTranscriptClipboard } from "./transcript-copy";
import { SpeakerStructureDialog, type SpeakerStructureEdit } from "./speaker-structure-dialog";
import { SpeakerVoiceSection, useSpeakerVoice } from "./voice";
import { listen } from "@tauri-apps/api/event";
import { invoke, isTauri } from "./ipc.ts";
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { CommonModal } from "./common-modal";
import { IconButton } from "./action-icon";
import { InfoPopover } from "./info-popover";
import { IssueNotice, ToastNotice } from "./toast";
import { DraftSaveQueue, registerPendingEdits, TranscriptOperationBusy } from "./draft-save";
import { hasUnsavedEdits } from "./transcript-unsaved";
import { SpeakerLabel } from "./speaker-label";
import { TranscriptRows, timeLabel, type TranscriptRowActions } from "./transcript-rows";
import { TranscriptScrollRegion } from "./transcript-scroll-region";
import { WorkspacePanel } from "./workspace-panel";
import { TranscriptSplit } from "./transcript-split";
import { useMeetingAudio } from "./meeting-audio";
import { jumpTargetRow, playbackTimeline } from "./playback-follow";
import { useFollowSwitch, usePlaybackHighlights } from "./playback-highlights";
import { useTranscriptTrackKinds } from "./transcript-track-kinds-hook";
import { overlayOpen } from "./keyboard";
import { canonicalPayload, projectTranscript, filterUtterances, searchTerm, speakerUtteranceCounts, activeSpeakers, addSpeaker, assignSpeakers, mergeSpeaker, splitUtterance, splitPosition, textPieces, type Analysis, type DraftPayload, type RecognitionReviewRange, type Speaker, type Utterance } from "./transcript-state";
import { retainedTextRows } from "./transcript-edit-session";
import { stopAllPlayback } from "./playback-barrier";
import { hasConsolidationCandidate } from "./transcript-groups";
import { readMeetingBodyForReview } from "./meeting-body-review";
import type { MeetingBodyReview } from "./generated/contracts";
import type { MinutesSource } from "./analysis-state";
import "./transcript-groups.css";
export { timeLabel } from "./transcript-rows";
export type { Analysis, DraftPayload } from "./transcript-state";

export interface Draft {
  id: string; meetingId: string; baseAnalysisId: string; payload: DraftPayload;
  lockVersion: number; contentHash: string; updatedAt: number;
}

// 表示名がない話者の欄には、既定の名前（label）を入れて開く。
const nameFieldValue = (speaker: Speaker) => speaker.displayName || speaker.label;
// 既定の名前のままの欄は未入力と同じに扱う。名前にすると、登録した声の名前が自動で付かなくなる。
const enteredName = (speaker: Speaker | undefined, value: string) => {
  const name = value.trim();
  return speaker && !speaker.displayName && name === speaker.label ? "" : name;
};

export function TranscriptEditor({ meetingId, sourceEpoch = 0, writeProtected = false, navigationLocked = false, visible = true, actionsHost, countHost, onAnalysisLoaded, onConsolidated }: {
  actionsHost?: HTMLElement | null;
  countHost?: HTMLElement | null;
  meetingId: string; sourceEpoch?: number; meetingTitle?: string; writeProtected?: boolean; navigationLocked?: boolean; playbackHost?: HTMLElement | null; visible?: boolean; onAnalysisLoaded?: (present: boolean, readOnly: boolean) => void; onConsolidated?: () => Promise<void>;
}) {
  const [analysis, setAnalysis] = useState<Analysis | null>(null);
  const analysisRef = useRef(analysis); analysisRef.current = analysis;
  const [queue] = useState(() => new DraftSaveQueue<DraftPayload, Draft>(
    async (draftId, expectedLockVersion, payload) => {
      const result = await invoke<Draft>("save_transcript_draft", { draftId, expectedLockVersion, payload });
      if (result.id !== draftId || result.meetingId !== meetingId || result.baseAnalysisId !== analysisRef.current?.id
        || result.lockVersion !== expectedLockVersion + 1 || !/^[a-f0-9]{64}$/.test(result.contentHash)
        || JSON.stringify(canonicalPayload(result.payload)) !== JSON.stringify(canonicalPayload(payload))) throw Error("文字起こしの保存結果が一致しません。入力を保持しています。");
      return result;
    }, canonicalPayload,
    async acknowledged => {
      const [base, saved] = await Promise.all([invoke<Analysis | null>("get_current_analysis", { meetingId }), invoke<Draft | null>("get_transcript_draft", { meetingId })]);
      if (base?.id !== acknowledged.baseAnalysisId || saved?.meetingId !== meetingId || saved.baseAnalysisId !== base.id) throw Error("文字起こしが変更されています。入力を保持しています。");
      return saved;
    },
  ));
  const [snapshot, setSnapshot] = useState(() => queue.snapshot());
  const [copyStatus, setCopyStatus] = useState<{ message: string; level: "success" | "error"; eventId: string } | null>(null);
  const copying = useRef(false);
  const composingInput = useRef(false);
  const [copyBusy, setCopyBusy] = useState(false);
  const [loading, setLoading] = useState(true), [busy, setBusy] = useState(false), [error, setError] = useState("");
  const [readOnly, setReadOnly] = useState(true);
  const sourceWritable = useRef(false);
  const [analysisError, setAnalysisError] = useState("");
  const [draftError, setDraftError] = useState("");
  const [review, setReview] = useState<MeetingBodyReview | null>(null);
  const analysisLoaded = useRef(onAnalysisLoaded); analysisLoaded.current = onAnalysisLoaded;
  const [texts, setTexts] = useState<Record<string, string>>({});
  const textRef = useRef(texts); textRef.current = texts;
  // initial は開いたときか保存したときの名前。変えていない間は、声の操作などで変わった名前を読み込み直す。
  const [nameEditor, setNameEditor] = useState<{ id: string; value: string; initial: string } | null>(null);
  const nameRef = useRef(nameEditor); nameRef.current = nameEditor;
  const nameFieldId = useId();
  // added は、保存するまで下書きに書かない新しい話者。newName は入力中の名前。
  const [assignmentEditor, setAssignmentEditor] = useState<{ utteranceId:string; analysisId:string; startUs:number; speakerIds:string[]; added:{ id:string; name:string }[]; newName:string } | null>(null);
  const assignmentRef = useRef(assignmentEditor); assignmentRef.current = assignmentEditor;
  const assignmentOpener = useRef<HTMLElement | null>(null);
  const [structureEditor,setStructureEditor]=useState<SpeakerStructureEdit|null>(null);
  const structureRef=useRef(structureEditor);structureRef.current=structureEditor;
  const structureOpener=useRef<HTMLElement|null>(null);
  const [adding, setAdding] = useState(false), [newName, setNewName] = useState("");
  const addingRef = useRef(false); addingRef.current = adding;
  const newNameRef = useRef(newName); newNameRef.current = newName;
  const nameOpener = useRef<HTMLElement | null>(null), addOpener = useRef<HTMLElement | null>(null);
  const mounted = useRef(true), running = useRef(false), barrier = useRef(async (_keepName = false) => {});
  const bodyFocus = useRef<HTMLElement | null>(null);
  // 未保存の編集の判定に使う入力。描画時点の値と、非同期の処理の後に読む最新の値。
  const openEdits = { texts, name: nameEditor, assignment: assignmentEditor, structure: structureEditor, adding };
  const latestEdits = () => ({ texts: textRef.current, name: nameRef.current, assignment: assignmentRef.current, structure: structureRef.current, adding: addingRef.current });
  const [jumpRequest,setJumpRequest]=useState<{id:string}|null>(null);
  const [speakerMount] = useState(() => { const node = document.createElement("div"); node.className = "workspace-panel-body speaker-panel-body"; return node; });
  const [speakerFilter, setSpeakerFilter] = useState(""), [query, setQuery] = useState("");
  const audio = useMeetingAudio(meetingId);
  const matching = !!analysis && snapshot.draft?.baseAnalysisId === analysis.id;
  const view = useMemo(() => analysis ? projectTranscript(analysis, matching ? snapshot.payload : null) : null, [analysis, matching, snapshot.payload]);
  const speakers = useMemo(() => view ? activeSpeakers(view, snapshot.payload) : [], [view, snapshot.payload]);
  const separated = analysis?.speakersSeparated !== false;
  const speakerCounts = useMemo(() => speakerUtteranceCounts(view?.utterances ?? []), [view]);
  const filtered = useMemo(() => view ? filterUtterances(view, speakerFilter, query) : [], [view, speakerFilter, query]);
  // 入力のたびに全発言の絞り込みや高さの索引を作り直さない。
  const textIdsKey = JSON.stringify(Object.keys(texts));
  const textIds = useMemo(() => JSON.parse(textIdsKey) as string[], [textIdsKey]);
  const shown = useMemo(() => textIds.length ? retainedTextRows(view?.utterances ?? [], filtered, textIds).rows : filtered,
    [view, filtered, textIds]);
  const assignmentId = assignmentEditor?.utteranceId;
  const retainedIds = useMemo(() => assignmentId ? [...textIds, assignmentId] : textIds, [textIds, assignmentId]);
  const consolidationCandidate=useRef<{view:Analysis;possible:boolean}|null>(null);
  const consolidationAttempt=useRef("");
  const consolidationOperation=useRef<{key:string;id:string}|null>(null);
  const [consolidationRetry,setConsolidationRetry]=useState(0),[consolidationError,setConsolidationError]=useState("");
  const tracks = useTranscriptTrackKinds(meetingId, analysis?.id ?? null);
  const following=useFollowSwitch(meetingId);
  const jumpToPlayback=()=>{
    if(!view)return;
    const target=view.utterances[jumpTargetRow(view.utterances,playbackTimeline.snapshot(),meetingId,analysis?.id??null,tracks.kinds)];
    if(!target)return;
    following.current=true;
    const hidden=!filtered.some(row=>row.id===target.id);
    if(hidden){setQuery("");setSpeakerFilter("");}
    setJumpRequest({id:target.id});
  };
  const playingIds = usePlaybackHighlights({ meetingId, analysisId: analysis?.id ?? null, rows: shown,
    active: visible && !navigationLocked, trackKinds: tracks.kinds });
  const viewDisabled = navigationLocked || busy;
  // The fieldset and live handlers apply temporary locks without updating every row.
  const rowsEditable = !writeProtected && !loading && !readOnly;
  const disabled = viewDisabled || !rowsEditable;
  const editable = !disabled && !!analysis;
  // Restore only after React has replaced the editor and unlocked its row.
  // A frame callback can precede that commit (notably in Chromium).
  useLayoutEffect(() => {
    const row = bodyFocus.current;
    if (!row) return;
    if (!row.isConnected || !visible || overlayOpen()) { bodyFocus.current = null; return; }
    if (disabled) return;
    if (document.activeElement !== document.body && !row.contains(document.activeElement)) { bodyFocus.current = null; return; }
    const body = row.querySelector<HTMLElement>(".transcript-body-edit");
    if (body) { bodyFocus.current = null; body.focus({ preventScroll: true }); }
  });
  const run = async (action: () => Promise<void>) => {
    if (running.current || navigationLocked || writeProtected || !sourceWritable.current) return;
    running.current = true; setBusy(true); setError("");
    try { await action(); } catch (cause) { if (mounted.current) setError(String(cause)); }
    finally { running.current = false; if (mounted.current) setBusy(false); }
  };
  const ensureDraft = async () => {
    if (!sourceWritable.current) throw Error("文字起こしの下書きの保存状態を確認できません。入力を保持しています。");
    const saved = queue.snapshot().draft;
    if (saved) {
      if (saved.meetingId !== meetingId || saved.baseAnalysisId !== analysis?.id) throw Error("編集対象が変わりました。入力を保持しています。");
      return;
    }
    if (!analysis) throw Error("文字起こしがありません。");
    const result = await invoke<Draft>("begin_transcript_draft", { meetingId, analysisId: analysis.id });
    if (result.meetingId !== meetingId || result.baseAnalysisId !== analysis.id) throw Error("編集対象が変わりました。");
    queue.load(result);
  };
  const stage = (inputs: Record<string, string>, name: typeof nameEditor) => queue.edit(payload => ({
    ...payload,
    utterances: [...payload.utterances.filter(item => !Object.hasOwn(inputs, item.utterance_id)), ...Object.entries(inputs).map(([id, text]) => {
      const row = projectTranscript(analysis!, payload).utterances.find(item => item.id === id);
      if (!row) throw Error("編集した発言が見つかりません。入力を保持しています。");
      return { utterance_id: id, effective_text: text, speaker_ids: row.speakerIds };
    })],
    speaker_names: name ? [...payload.speaker_names.filter(item => item.speaker_id !== name.id), { speaker_id: name.id, display_name: enteredName(projectTranscript(analysis!, payload).speakers.find(speaker => speaker.id === name.id), name.value) || null }] : payload.speaker_names,
  }));
  const saveInputs = async (inputs: Record<string, string>, name: typeof nameEditor, retry = false, keepName = false) => {
    const focusedRow = document.activeElement?.closest<HTMLElement>("[data-utterance-id]");
    const returnFocus = focusedRow && Object.hasOwn(inputs, focusedRow.dataset.utteranceId ?? "") ? focusedRow : null;
    await ensureDraft(); stage(inputs, name); await (retry ? queue.retry() : queue.flush());
    if (!mounted.current) return;
    bodyFocus.current = returnFocus ?? null;
    setTexts(current => Object.fromEntries(Object.entries(current).filter(([id, value]) => inputs[id] !== value)));
    if (name && nameRef.current?.id === name.id && nameRef.current.value === name.value) setNameEditor(keepName ? { ...name, initial: name.value } : null);
  };
  // keepName は話者のモーダルの中の操作：入力中の名前は保存し、モーダルは閉じない。
  barrier.current = async (keepName = false) => {
    if (running.current) throw new TranscriptOperationBusy("文字起こしを保存中です。完了後に操作してください。");
    if (structureRef.current) throw Error("分割・統合を保存するか、閉じてから操作してください。");
    if (assignmentRef.current) throw Error("話者の変更を保存するか、閉じてから操作してください。");
    if (addingRef.current) throw Error("話者の作成を保存するか、閉じてから操作してください。");
    const inputs = { ...textRef.current }, editing = nameRef.current;
    const name = editing && (!keepName || editing.value !== editing.initial) ? { ...editing } : null;
    if (!sourceWritable.current && hasUnsavedEdits(queue.snapshot(), { ...latestEdits(), texts: inputs, name }, { name: "open", saving: false, error: false })) throw Error("文字起こしの下書きの保存状態を確認できません。入力を保持しています。");
    if (!Object.keys(inputs).length && !name) { await queue.flush(); return; }
    running.current = true; setBusy(true);
    try { await saveInputs(inputs, name, false, keepName); } finally { running.current = false; if (mounted.current) setBusy(false); }
  };
  useEffect(() => {
    mounted.current = true;
    const unsubscribe = queue.subscribe(() => { if (mounted.current) setSnapshot(queue.snapshot()); });
    const unregister = registerPendingEdits(() => barrier.current(), () => {
      const current = queue.snapshot();
      return running.current || composingInput.current || hasUnsavedEdits(current, latestEdits(), { name: "open", saving: true, error: false });
    }, () => {
      if (composingInput.current) throw Error("文字起こしの日本語入力を確定してから退避してください。");
      return { kind: "transcript", meetingId, input: {
        analysisId: analysisRef.current?.id ?? null,
        draft: queue.snapshot().payload,
        texts: textRef.current,
        speakerName: nameRef.current,
        assignment: assignmentRef.current,
        structure: structureRef.current,
        addingSpeakerName: addingRef.current ? newNameRef.current : null,
      } };
    });
    if (!isTauri()) setLoading(false);
    return () => { mounted.current = false; unsubscribe(); unregister(); speakerMount.remove(); };
  }, [meetingId, queue, speakerMount]);
  useEffect(()=>{
    if(!analysis||!view||disabled||!visible||running.current||overlayOpen()
      ||hasUnsavedEdits(snapshot,openEdits,{name:"open",saving:true,error:true}))return;
    const key=`${analysis.id}:${snapshot.draft?.contentHash??""}:${consolidationRetry}`;
    if(consolidationAttempt.current===key)return;
    if(consolidationCandidate.current?.view!==view){
      consolidationCandidate.current={view,possible:hasConsolidationCandidate(view.utterances)};
    }
    if(!consolidationCandidate.current.possible)return;
    consolidationAttempt.current=key;
    const sourceKey=`${analysis.id}:${snapshot.draft?.contentHash??""}`;
    if(consolidationOperation.current?.key!==sourceKey)consolidationOperation.current={key:sourceKey,id:crypto.randomUUID()};
    const operationId=consolidationOperation.current.id;
    void run(async()=>{
      setConsolidationError("");
      try {
        await stopAllPlayback();
        const result=await invoke<{analysis:Analysis;draft:Draft|null;changed:boolean;speakerIdMap:Record<string,string>;speakerColorKeys:Record<string,string>;speakerShares?:Analysis["speakerShares"]}>("consolidate_transcript",{request:{meetingId,analysisId:analysis.id,expectedContentHash:analysis.contentHash,expectedDraft:snapshot.draft?{id:snapshot.draft.id,lockVersion:snapshot.draft.lockVersion}:null,operationId}});
        if(!mounted.current)return;
        if(!result||result.analysis.meetingId!==meetingId||!/^[a-f0-9]{64}$/.test(result.analysis.contentHash)
          ||result.changed&&(result.analysis.id===analysis.id||result.draft!==null||result.analysis.utterances.length>=view.utterances.length)
          ||!result.changed&&(result.analysis.id!==analysis.id||result.analysis.contentHash!==analysis.contentHash))throw Error("発言統合の保存結果が一致しません。再読込してください。");
        if(result.changed){
          if(speakers.some(speaker=>!result.analysis.speakers.some(next=>next.id===result.speakerIdMap?.[speaker.id])))throw Error("発言統合後の話者の対応を確認できません。再試行してください。");
          if(result.analysis.speakers.some(speaker=>!result.speakerColorKeys?.[speaker.id]))throw Error("発言統合後の話者の表示を確認できません。再試行してください。");
          setSpeakerFilter(current=>current===""||current==="unknown"?current:result.speakerIdMap[current]??current);
          const consolidated={...result.analysis,speakerColorKeys:result.speakerColorKeys,speakerShares:result.speakerShares,speakersSeparated:analysis.speakersSeparated};
          analysisRef.current=consolidated;setAnalysis(consolidated);queue.load(result.draft);await onConsolidated?.();
        }
      } catch(cause) {if(mounted.current)setConsolidationError(String(cause));}
    });
  },[analysis,view,disabled,visible,snapshot.draft,snapshot.error,snapshot.saving,snapshot.dirty,texts,nameEditor,assignmentEditor,structureEditor,adding,consolidationRetry]);
  const copyTranscript = async () => {
    if (copying.current || viewDisabled || (!analysis && !review)) return;
    copying.current = true; setCopyBusy(true);
    try {
      await writeTranscriptClipboard(async () => {
        if (composingInput.current) throw Error("日本語入力を確定してからコピーしてください。");
        if (review) return review.text;
        if (!analysis) throw Error("文字起こしを読み込んでください。");
        if (readOnly || writeProtected) {
          const current = view ?? analysis;
          return transcriptCopyText({ ...current, utterances: current.utterances.map(row => ({ ...row, effectiveText: textRef.current[row.id] ?? row.effectiveText })) });
        }
        await barrier.current();
        if (!mounted.current || analysisRef.current !== analysis) throw Error("文字起こしが変更されました。もう一度コピーしてください。");
        const saved = queue.snapshot();
        if (saved.error || saved.dirty || saved.saving) throw Error("文字起こしの保存を確認してからコピーしてください。");
        const projected = projectTranscript(analysis, saved.draft?.baseAnalysisId === analysis.id ? saved.payload : null);
        return transcriptCopyText(projected);
      });
      if (mounted.current) setCopyStatus({ message: "文字起こしをコピーしました。", level: "success", eventId: crypto.randomUUID() });
    } catch (cause) { if (mounted.current) setCopyStatus({ message: `コピーできませんでした: ${String(cause)}`, level: "error", eventId: crypto.randomUUID() }); }
    finally { copying.current = false; if (mounted.current) setCopyBusy(false); }
  };
  const reviewDuration = audio?.canPlay ? audio.durationUs : null;
  const audioDuration = audio?.durationUs ?? null;
  const sourceUnavailable = !!(audio?.sourceUnavailable || audio?.summaryError);
  const { reviewRanges, unavailableCount, unknownCount } = useMemo(() => {
    const reviewRanges: RecognitionReviewRange[] = [];
    let unavailableCount = 0, unknownCount = 0;
    for (const range of analysis?.reviewRanges ?? []) {
      if (range.reason !== "repetition_in_whole_input" && range.reason !== "repetition_after_recovery") unknownCount++;
      else if (sourceUnavailable || audioDuration !== null && range.endUs > audioDuration) unavailableCount++;
      else if (reviewDuration !== null) reviewRanges.push(range);
    }
    return { reviewRanges, unavailableCount, unknownCount };
  }, [analysis, audioDuration, reviewDuration, sourceUnavailable]);
  const analysisId = analysis?.id;
  const rangeCount = analysis?.reviewRanges?.length ?? 0;
  useEffect(() => {
    if (visible && analysisId && rangeCount) {
      void invoke("record_transcript_review", { meetingId, analysisId, rangeCount, unavailableCount, unknownCount }).catch(() => {});
    }
  }, [visible, meetingId, analysisId, rangeCount, unavailableCount, unknownCount]);
  const editorActions = <>
    <div className="transcript-find-actions">
      {analysis && (draftError || reviewRanges.length > 0) && <InfoPopover label="文字起こしの注意事項"
        triggerLabel="文字起こしの注意事項を開く" triggerIcon="warning" popupClassName="transcript-warning-popup" lazy>
        {draftError && <div className="transcript-draft-warning">
          <p>編集中の内容を読み込めなかったため、確定本文を閲覧専用で表示しています。文字起こしを再読込してください。</p>
          <button type="button" className="small-secondary" disabled={viewDisabled} onClick={() => void reloadVoice()}>文字起こしを再読込</button>
        </div>}
        {!!reviewRanges.length && <>
          {!analysis.utterances.length && <p>文字起こしできた発言がありません。該当区間の音声を確認してください。</p>}
          <ul className="transcript-warning-ranges">{reviewRanges.map((range, index) => {
            const time = `${timeLabel(range.startUs)}–${timeLabel(range.endUs)}`;
            return <li key={`${range.trackId}:${range.startUs}:${index}`}>
              <button type="button" className="utterance-stamp" aria-label={time + "の音声を再生"}
                disabled={viewDisabled || audio?.locked} onClick={() => {
                  if (audio && reviewDuration !== null) void audio.playReference({kind:"interval",startUs:range.startUs,endUs:range.endUs,expectedDurationUs:reviewDuration});
                }}>{time}</button>
              <p>{range.reason === "repetition_in_whole_input"
                ? "同じ発言が繰り返し文字起こしされた可能性があります。音声を聞き、必要に応じて発言を修正してください。"
                : "この区間は文字起こしできませんでした。音声を聞いて内容を確認してください。"}</p>
            </li>;
          })}</ul>
        </>}
      </InfoPopover>}
      {analysis && <div className="transcript-search"><label><span className="sr-only">発言を検索</span><input type="search" placeholder="発言を検索" disabled={viewDisabled} value={query} onChange={event => setQuery(event.target.value)} maxLength={1000} /></label></div>}
      <IconButton label="文字起こしをコピー" icon="copy" disabled={viewDisabled || copyBusy || (!review?.text && !view?.utterances.length)} onClick={() => void copyTranscript()} />
    </div>
    {analysis && <button type="button" className="small-secondary" disabled={viewDisabled || !visible} onClick={jumpToPlayback}>再生位置へ移動</button>}
  </>;
  const openText = (utterance: Utterance) => { if (editable) setTexts(current => Object.hasOwn(current, utterance.id) ? current : { ...current, [utterance.id]: utterance.effectiveText }); };
  const cancelText = (id: string) => { if (!viewDisabled && !snapshot.error && !snapshot.dirty) {
    const row = document.activeElement?.closest<HTMLElement>("[data-utterance-id]");
    bodyFocus.current = row?.dataset.utteranceId === id ? row : null;
    setTexts(current => Object.fromEntries(Object.entries(current).filter(([key]) => key !== id)));
  } };
  const openName = (id: string, opener: HTMLElement) => {
    const speaker = speakers.find(item => item.id === id); if (!speaker || !editable) return;
    const value = nameFieldValue(speaker);
    nameOpener.current = opener; voice.reopen(); setNameEditor({ id, value, initial: value });
  };
  const saveAssignment = async (retry = false) => {
    const editing = assignmentRef.current;
    if (!editing || !analysis || editing.analysisId !== analysis.id) throw Error("話者の変更対象が変わりました。会議を開き直してください。");
    if (retry) await queue.retry();
    else {
      await ensureDraft();
      // 入力したままの名前も、追加して割り当てる。
      const typed = editing.newName.trim();
      const added = typed ? [...editing.added, { id: "manual:" + crypto.randomUUID(), name: typed }] : editing.added;
      const ids = typed ? [...editing.speakerIds, added[added.length - 1].id] : editing.speakerIds;
      queue.edit(payload => assignSpeakers(analysis, added.filter(speaker => ids.includes(speaker.id))
        .reduce((next, speaker) => addSpeaker(analysis, next, speaker.id, speaker.name), payload), [editing.utteranceId], ids));
      await queue.flush();
    }
    if (mounted.current) setAssignmentEditor(null);
  };
  const saveStructure = async (retry=false) => {
    const edit=structureRef.current;
    if(!edit||!analysis||edit.analysisId!==analysis.id)throw Error("編集する解析版が変更されています。");
    if(retry)await queue.retry();
    else {
      await ensureDraft();
      queue.edit(payload=>{
        if(edit.kind==="merge")return mergeSpeaker(analysis,payload,edit.sourceId,edit.targetId);
        const selected=edit.utterance;
        const staged={...payload,utterances:[...payload.utterances.filter(u=>u.utterance_id!==selected.id),{utterance_id:selected.id,effective_text:selected.effectiveText,speaker_ids:selected.speakerIds}]};
        const assignments=[edit.first,edit.second].map(id=>id==="keep"?selected.speakerIds:id?[id]:[]) as [string[],string[]];
        return splitUtterance(analysis,staged,selected.id,splitPosition(selected.startUs,selected.endUs,edit.seconds),edit.offset,[`split:${crypto.randomUUID()}`,`split:${crypto.randomUUID()}`],assignments);
      });
      await queue.flush();
    }
    if(!mounted.current)return;
    if(edit.kind==="split"){
      setTexts(current=>Object.fromEntries(Object.entries(current).filter(([id,value])=>id!==edit.utterance.id||value!==edit.utterance.effectiveText)));
      setAssignmentEditor(null);
    } else if(speakerFilter===edit.sourceId)setSpeakerFilter(edit.targetId);
    setStructureEditor(null);
  };
  const assignable = [...speakers, ...(assignmentEditor?.added ?? []).map(speaker => ({ id: speaker.id, label: speaker.name, displayName: speaker.name }))];
  const assignmentTitle = separated || assignable.length ? "の話者を変更" : "の話者を設定";
  const assignNameInput = useRef<HTMLInputElement>(null);
  const retry = () => run(() => structureRef.current ? saveStructure(true) : assignmentRef.current ? saveAssignment(true) : saveInputs({ ...textRef.current }, nameRef.current && { ...nameRef.current }, true));
  const play = (utterance: Utterance) => {
    if (!analysis || !audio) return;
    void audio.playReference(utterance.sourceUtteranceId && snapshot.draft ? { kind:"draftUtterance", request: {
      meetingId, analysisId: analysis.id, expectedContentHash: analysis.contentHash, expectedDraft: { id: snapshot.draft.id, lockVersion: snapshot.draft.lockVersion },
      utteranceId: utterance.id, expectedStartUs: utterance.startUs, expectedEndUs: utterance.endUs,
    } } : { kind:"utterance", analysisId:analysis.id, utteranceId:utterance.id, expectedContentHash:analysis.contentHash,
      startUs:utterance.startUs, endUs:utterance.endUs });
  };
  const [transcriptRefresh,setTranscriptRefresh]=useState(0);
  const [sourceRefresh,setSourceRefresh]=useState(0);
  const refreshKey=`${sourceRefresh}:${transcriptRefresh}`;
  const appliedRefresh=useRef<string | null>(null);
  const reading=useRef<Promise<void>>(Promise.resolve());
  const reloadVoice=async()=>{setTranscriptRefresh(value=>value+1);};
  // 解析の状態が変わった合図は、結果が同じでも届く（会議を開いた直後など）。版と下書きが
  // 読み込み済みと同じなら全文は読まない。確認できないときは読み直す。
  const checkedEpoch=useRef(sourceEpoch), sourceCheck=useRef(0);
  useEffect(()=>{
    if(!isTauri()||checkedEpoch.current===sourceEpoch)return;
    checkedEpoch.current=sourceEpoch;
    const check=++sourceCheck.current;
    void (async()=>{
      const source=await invoke<MinutesSource>("get_minutes_source",{meetingId}).catch(()=>null);
      for(let waited:Promise<void>|null=null;waited!==reading.current;){waited=reading.current;await waited;}
      if(check!==sourceCheck.current||!mounted.current)return;
      const base=analysisRef.current, draft=queue.snapshot().draft;
      if(!source||!sourceWritable.current||source.currentId!==(base?.id??null)||source.contentHash!==(base?.contentHash??null)
        ||source.draft?.id!==draft?.id||source.draft?.lockVersion!==draft?.lockVersion)setSourceRefresh(value=>value+1);
    })();
  },[sourceEpoch]);
  useEffect(()=>{
    if(!isTauri())return;
    let disposed=false;
    const subscriptions=["voice-identity-changed","analysis-version-changed"].map(event=>listen<string>(event,message=>{
      if(message.payload===meetingId&&!disposed)setTranscriptRefresh(value=>value+1);
    }));
    return()=>{disposed=true;for(const subscription of subscriptions)void subscription.then(unlisten=>unlisten());};
  },[meetingId]);
  useEffect(()=>{
    // Keep incoming heads pending while there is an unfinished local edit.
    if(!isTauri()||refreshKey===appliedRefresh.current||busy||(!visible&&appliedRefresh.current!==null)||running.current
      ||hasUnsavedEdits(snapshot,openEdits,{name:"changed",saving:true,error:true}))return;
    let disposed=false;
    const current=queue.snapshot();
    const canApply = () => {
      const latest=queue.snapshot();
      return !disposed&&mounted.current&&!running.current&&latest.draft===current.draft&&latest.payload===current.payload
        &&!hasUnsavedEdits(latest,latestEdits(),{name:"changed",saving:true,error:true});
    };
    sourceWritable.current=false; setReadOnly(true);
    // Start both reads together. Only the editing gate waits for the draft.
    const draftRead=invoke<Draft|null>("get_transcript_draft",{meetingId}).then(draft=>({ draft }), cause=>({ cause }));
    reading.current=(async()=>{
      let base: Analysis | null;
      try {
        base=await invoke<Analysis|null>("get_current_analysis",{meetingId});
        if (base !== null && (!base || base.meetingId !== meetingId || typeof base.id !== "string" || !/^[a-f0-9]{64}$/.test(base.contentHash)
          || !Array.isArray(base.speakers) || !Array.isArray(base.utterances) || base.utterances.some(row => typeof row?.effectiveText !== "string" || !Array.isArray(row.speakerIds)))) throw Error("文字起こし本文の取得結果を確認できません。");
      } catch(cause) {
        if (!canApply()) return;
        setAnalysis(null); setAnalysisError(String(cause)); setDraftError(""); setLoading(false);
        analysisLoaded.current?.(false,true);
        const fallback=await readMeetingBodyForReview(meetingId,"transcript").catch(()=>null);
        if (!canApply()) return;
        appliedRefresh.current=refreshKey; queue.load(null); setReview(fallback);
        analysisLoaded.current?.(!!fallback,true);
        return;
      }
      if (!canApply()) return;
      if(base?.id!==analysisRef.current?.id)setSpeakerFilter("");
      analysisRef.current=base; setAnalysis(base); setAnalysisError(""); setReview(null); setLoading(false);
      analysisLoaded.current?.(!!base,true);
      const result=await draftRead;
      if (!canApply()) return;
      appliedRefresh.current=refreshKey;
      try {
        if ("cause" in result) throw result.cause;
        // A successful null means there is no usable saved draft. Only native
        // storage can establish this after checking or discarding bad records.
        const { draft } = result;
        if(draft!==null && (!draft || !base || draft.meetingId!==meetingId || draft.baseAnalysisId!==base.id || typeof draft.id!=="string"
          || !Number.isSafeInteger(draft.lockVersion) || !/^[a-f0-9]{64}$/.test(draft.contentHash))) throw Error("文字起こしの下書きが確定本文と一致しません。");
        if (draft) canonicalPayload(draft.payload);
        queue.load(draft); setDraftError("");
        sourceWritable.current=true; setReadOnly(false);
        analysisLoaded.current?.(!!base,false);
      } catch(cause) {
        queue.load(null); setDraftError(String(cause));
      }
    })();
    return()=>{disposed=true;};
  },[refreshKey,meetingId,queue,busy,visible,snapshot.draft,snapshot.payload,snapshot.dirty,snapshot.saving,snapshot.error,texts,nameEditor,adding,assignmentEditor,structureEditor]);
  // 声の情報は本文を使わないので、保存済みの下書きのうち話者に関わる部分だけを版に含める。
  // 登録候補に出す本文は、話者の編集を開くときと声の操作の前に読み直す。
  const savedSpeakers = useMemo(() => {
    if (!analysis) return "";
    const saved = projectTranscript(analysis, snapshot.draft?.baseAnalysisId === analysis.id ? snapshot.draft.payload : null);
    return JSON.stringify([saved.utterances.map(row => [row.id, [...row.speakerIds].sort()]), saved.speakers.map(speaker => [speaker.id, speaker.displayName])]);
  }, [analysis, snapshot.draft]);
  const voice = useSpeakerVoice({
    meetingId, visible, locked: disabled || !!snapshot.error || !visible,
    revision: analysis && separated ? `${analysis.id}:${analysis.contentHash}:${savedSpeakers}:${transcriptRefresh}` : null,
    beforeOperation: () => barrier.current(true), onChanged: reloadVoice,
    onPlay: async window => {
      if(!audio?.canPlay||audio.locked||audio.durationUs===null||!analysis)throw Error("登録元の音声を再生できません。");
      const mode="mixed" as const;
      if(!audio.modes.includes("mixed"))throw Error("登録元の音声トラックを確認できません。");
      await audio.start(analysis.id,`voice-preview:${window.trackId}:${window.startUs}`,{meetingId,mode,startUs:window.startUs,endUs:window.endUs,expectedDurationUs:audio.durationUs});
    },
  });
  const editingSpeaker = speakers.find(speaker => speaker.id === nameEditor?.id);
  const speakerEditorOpen = !!nameEditor;
  // 登録モーダルを閉じて見出しへ戻ったときの枠は、キーボードで操作したときだけ出す。
  // WebKit は、マウスで閉じた後にスクリプトで戻したフォーカスも :focus-visible にするため、最後の操作を覚える。
  useEffect(() => {
    if (!speakerEditorOpen) return;
    const root = document.documentElement;
    const pointer = () => { root.dataset.speakerEditorInput = "pointer"; };
    const key = (event: KeyboardEvent) => { if (!["Shift", "Control", "Alt", "Meta"].includes(event.key)) root.dataset.speakerEditorInput = "keyboard"; };
    document.addEventListener("pointerdown", pointer, true);
    document.addEventListener("keydown", key, true);
    return () => {
      document.removeEventListener("pointerdown", pointer, true);
      document.removeEventListener("keydown", key, true);
      delete root.dataset.speakerEditorInput;
    };
  }, [speakerEditorOpen]);
  // 話者のモーダルを開いたまま読み直したとき：名前を入力欄へ反映し、続けられないときは閉じる。
  useEffect(() => {
    if (!nameEditor || nameEditor.value !== nameEditor.initial) return;
    if (analysisError || draftError) { setNameEditor(null); return; }
    if (disabled) return;
    if (!editingSpeaker) { setNameEditor(null); return; }
    const value = nameFieldValue(editingSpeaker);
    if (value !== nameEditor.value) setNameEditor({ id: nameEditor.id, value, initial: value });
  }, [nameEditor, editingSpeaker, disabled, analysisError, draftError]);
  const rowActions = useRef<TranscriptRowActions>(null!);
  rowActions.current = {
    play: (utterance, toggle) => {
      if (viewDisabled || running.current || !visible || !audio?.canPlay || audio.locked) return;
      if (toggle && audio.selected === utterance.id && audio.available && !audio.atEnd) audio.toggle();
      else play(utterance);
    },
    openText: utterance => { if (visible && !running.current) openText(utterance); },
    changeText: (id, text) => { if (editable && visible && !running.current) setTexts(current => ({ ...current, [id]: text })); },
    saveText: id => {
      if (!disabled && visible && !snapshot.error && Object.hasOwn(textRef.current, id)) void run(() => saveInputs({ [id]: textRef.current[id] }, null));
    },
    cancelText: id => { if (visible && !running.current) cancelText(id); },
    assign: (utterance, opener) => {
      if (!editable || running.current || !visible || snapshot.error || !analysis) return;
      assignmentOpener.current = opener; setError("");
      setAssignmentEditor({ utteranceId:utterance.id, analysisId:analysis.id, startUs:utterance.startUs, speakerIds:[...utterance.speakerIds], added:[], newName:"" });
    },
  };
  return <section className="transcript-card" aria-label="文字起こし編集" onCompositionStartCapture={() => { composingInput.current = true; }} onCompositionEndCapture={() => { composingInput.current = false; }}>
    {analysis && countHost && createPortal(<span className="transcript-count">{filtered.length} / {view?.utterances.length ?? 0} 発言</span>, countHost)}
    {actionsHost ? createPortal(editorActions, actionsHost) : <div className="transcript-actions">{editorActions}</div>}
    <ToastNotice scope={meetingId} type="transcript-copy" message={copyStatus?.message} level={copyStatus?.level} eventId={copyStatus?.eventId} />
    {loading && <p className="transcript-state" role="status">文字起こしを読み込んでいます。</p>}
    {!loading && !analysis && !analysisError && !draftError && <p className="transcript-state">文字起こしはまだありません。</p>}
    {analysisError && <p className="transcript-state meeting-document-notice" role="status">保存済みの文字起こしを確認できませんでした。{review && (review.complete ? "読み取れた本文を閲覧専用で表示しています。" : "読み取れた発言だけを閲覧専用で表示しています。")}</p>}
    {!analysis && draftError && <p className="transcript-state meeting-document-notice" role="status">文字起こしの下書きを確認できません。閲覧できる確定本文はありません。編集中の内容は表示できません。</p>}
    {(analysisError || !analysis && draftError) && <div className="transcript-feedback"><IconButton label="文字起こしを再読込" icon="refresh" disabled={viewDisabled} onClick={() => void reloadVoice()} /></div>}
    <ToastNotice scope={meetingId} type="transcript-integrity" level="warning" meetingId={meetingId} historyOnly
      message={analysisError ? "文字起こしの保存状態に確認が必要です。" : draftError ? "文字起こしの下書きに確認が必要です。" : ""} />
    {review && <pre className="transcript-state transcript-review-text" aria-label="確認用の文字起こし本文" tabIndex={0}>{review.text}</pre>}
    {analysis && <TranscriptSplit active={visible} speakers={separated ? <WorkspacePanel content={speakerMount} label="話者一覧" active={visible} query="(max-width: 760px)" /> : null}>
      {separated && createPortal(<>
        <div className="speaker-tools">
          <button type="button" className="small-secondary" disabled={!editable||!!snapshot.error||speakers.length<2} onClick={event=>{
            structureOpener.current=event.currentTarget;setError("");setStructureEditor({kind:"merge",analysisId:analysis.id,sourceId:speakers[0]?.id??"",targetId:speakers[1]?.id??"",choices:speakers.map(s=>({...s})),affected:view?.utterances.filter(u=>u.speakerIds.includes(speakers[0]?.id)).length??0});
          }}>話者を統合</button>
          <IconButton label="話者を追加" icon="plus" disabled={!editable || speakers.length >= 100} onClick={event => { addOpener.current = event.currentTarget; setNewName(""); setAdding(true); }} />
        </div>
        <div className="speaker-filters" aria-label="話者一覧から絞り込み">
          <button type="button" className="speaker-filter" aria-pressed={!speakerFilter} onClick={() => setSpeakerFilter("")}>すべての発言 <span>{view?.utterances.length ?? 0}</span></button>
          {!!speakerCounts.get("unknown") && <button type="button" className="speaker-filter" aria-pressed={speakerFilter === "unknown"} onClick={() => setSpeakerFilter("unknown")}>話者不明の発言 <span>{speakerCounts.get("unknown")}</span></button>}
        </div>
        <div className="speaker-grid">{speakers.map(speaker => {
          const name = speaker.displayName || speaker.label;
          const candidate = voice.hasCandidate(speaker.id) ? "speaker-candidate-" + speaker.id : undefined;
          return <div key={speaker.id} className="speaker-list-row" data-selected={speakerFilter === speaker.id} data-silent={!speakerCounts.get(speaker.id) || undefined} role="group" aria-label={name}>
            <button type="button" className="speaker-name-button" aria-label={name + "を編集"} aria-describedby={candidate} aria-haspopup="dialog" disabled={!editable} onClick={event => openName(speaker.id, event.currentTarget)}><SpeakerLabel meetingId={meetingId} speakerId={speaker.id} colorKey={view?.speakerColorKeys?.[speaker.id]} name={name} />{candidate && <span id={candidate} className="speaker-candidate-dot" role="img" aria-label="照合の候補があります" title="照合の候補があります" />}</button>
            <button type="button" className="speaker-count-filter" aria-label={name + "の発言で絞り込み"} aria-pressed={speakerFilter === speaker.id} onClick={() => setSpeakerFilter(speaker.id)}>{speakerCounts.get(speaker.id) ?? 0}発言</button>
          </div>;
        })}</div>
      </>, speakerMount)}
        {view && shown.length > 0 ? <TranscriptScrollRegion view={view} rows={shown} filterKey={JSON.stringify([speakerFilter, query])}
          disabled={viewDisabled} visible={visible} retainedIds={retainedIds} jumpRequest={jumpRequest}
          followIds={playingIds} following={following}
          onJumpHandled={() => setJumpRequest(null)} renderRows={placements =>
          <TranscriptRows rows={shown} placements={placements} texts={texts} playingIds={playingIds} meetingId={meetingId} speakers={speakers}
            colorKeys={view?.speakerColorKeys} separated={separated} searchTerm={searchTerm(query)}
            canPlay={!!audio?.canPlay} editable={rowsEditable} saveFailed={!!snapshot.error} dirty={snapshot.dirty} actions={rowActions} />} />
          : <p className="transcript-empty-results">条件に一致する発言はありません。</p>}
    </TranscriptSplit>}
    <IssueNotice scope={meetingId} type="transcript-consolidation" label="発言の統合" message={consolidationError}/>
    <IssueNotice scope={meetingId} type="transcript-save" label="文字起こしの保存" message={snapshot.error || error} action={snapshot.error ? { kind: "retry", label: "文字起こし保存を再試行", disabled, run: retry } : undefined} />
    {(consolidationError || snapshot.error) && <div className="transcript-feedback">
      {consolidationError && <button type="button" className="small-secondary" disabled={disabled} onClick={() => setConsolidationRetry(value => value + 1)}>発言統合を再試行</button>}
      {snapshot.error && <button type="button" className="small-secondary" disabled={disabled} onClick={() => void retry()}>保存を再試行</button>}
    </div>}
    <SpeakerStructureDialog edit={visible?structureEditor:null} speakers={speakers} disabled={disabled} issue={snapshot.error||error} saveFailed={!!snapshot.error} onChange={edit=>setStructureEditor(edit.kind==="merge"?{...edit,affected:view?.utterances.filter(u=>u.speakerIds.includes(edit.sourceId)).length??0}:edit)} onSave={retry=>void run(()=>saveStructure(retry))} onDismiss={()=>setStructureEditor(null)} restoreTarget={()=>structureOpener.current} onPlay={()=>{if(structureRef.current?.kind==="split")play(structureRef.current.utterance);}} playing={!!audio?.playing} onPause={()=>audio?.toggle()} canPlay={!!audio?.canPlay&&!audio.locked&&!audio.preparing}/>
    <CommonModal portal open={visible && !!assignmentEditor} blocked={disabled || !!snapshot.error} onDismiss={() => setAssignmentEditor(null)} restoreTarget={() => assignmentOpener.current} dismissLabel="閉じる" className="speaker-assignment-dialog" aria-label={timeLabel(assignmentEditor?.startUs ?? 0) + assignmentTitle}>
      <h2>{timeLabel(assignmentEditor?.startUs ?? 0)}{assignmentTitle}</h2>
      <fieldset><legend>この発言の話者</legend>
        {assignable.map(speaker => <label key={speaker.id}><input type="checkbox" disabled={!editable || !!snapshot.error} checked={assignmentEditor?.speakerIds.includes(speaker.id) ?? false} onChange={event => {
          const checked = event.target.checked;
          setAssignmentEditor(current => current && ({ ...current, speakerIds:checked ? [...current.speakerIds, speaker.id] : current.speakerIds.filter(id => id !== speaker.id) }));
        }} />{speaker.displayName || speaker.label}</label>)}
        {!assignable.length && <p>この会議には、まだ話者がありません。名前を入力して追加してください。</p>}
      </fieldset>
      {!separated && <div className="speaker-assignment-new">
        <label>新しい話者の名前<input ref={assignNameInput} value={assignmentEditor?.newName ?? ""} maxLength={200} disabled={!editable || !!snapshot.error} onChange={event => setAssignmentEditor(current => current && ({ ...current, newName: event.target.value }))} /></label>
        <button type="button" className="small-secondary" disabled={!editable || !!snapshot.error || !assignmentEditor?.newName.trim() || assignable.length >= 100} onClick={() => {
          const id = "manual:" + crypto.randomUUID();
          setAssignmentEditor(current => current && ({ ...current, newName: "", added: [...current.added, { id, name: current.newName.trim() }], speakerIds: [...current.speakerIds, id] }));
          assignNameInput.current?.focus();
        }}>追加</button>
      </div>}

      <div className="transcript-actions"><button type="button" className="small-secondary" disabled={disabled||!!snapshot.error||!assignmentEditor||!view?.utterances.some(u=>u.id===assignmentEditor.utteranceId&&textPieces(textRef.current[u.id]??u.effectiveText).length>=2&&u.endUs-u.startUs>=2)} onClick={event=>{
        const selected=view?.utterances.find(u=>u.id===assignmentEditor?.utteranceId);if(!selected||!assignmentEditor||!analysis)return;
        structureOpener.current=event.currentTarget;setError("");setStructureEditor({kind:"split",analysisId:analysis.id,utterance:{...selected,effectiveText:textRef.current[selected.id]??selected.effectiveText,speakerIds:assignmentEditor.speakerIds.filter(id=>speakers.some(s=>s.id===id))},seconds:((selected.endUs-selected.startUs)/2_000_000).toFixed(6),offset:Math.floor(textPieces(textRef.current[selected.id]??selected.effectiveText).length/2),first:"keep",second:"keep"});
      }}>発言を手動分割</button><button type="button" disabled={disabled || !!snapshot.error} onClick={() => void run(() => saveAssignment())}>保存</button>{snapshot.error && <button type="button" disabled={disabled} onClick={() => void run(() => saveAssignment(true))}>保存を再試行</button>}</div>
    </CommonModal>
    <CommonModal nested open={visible && !!nameEditor} blocked={disabled || !!snapshot.error || voice.busy} onDismiss={() => setNameEditor(null)} restoreTarget={() => nameOpener.current} className="speaker-name-editor speaker-name-dialog" aria-label="話者の編集">
      <h2>話者の編集</h2>
      <div className="speaker-card">
        <div className="heading-with-info"><h3><label htmlFor={nameFieldId}>表示名</label></h3></div>
        <input id={nameFieldId} autoFocus value={nameEditor?.value ?? ""} maxLength={200} disabled={disabled} onChange={event => setNameEditor(current => current && { ...current, value: event.target.value })} />
        <div className="transcript-actions"><button type="button" disabled={disabled || !!snapshot.error} onClick={() => { if (nameRef.current) void run(() => saveInputs({}, { ...nameRef.current! })); }}>保存</button>{snapshot.error && <button type="button" disabled={disabled} onClick={() => void retry()}>保存を再試行</button>}</div>
      </div>
      {editingSpeaker && <SpeakerVoiceSection voice={voice} speaker={editingSpeaker} personName={enteredName(editingSpeaker, nameEditor?.value ?? "")} />}
    </CommonModal>
    {voice.dialog}
    <CommonModal open={visible && adding} blocked={disabled || !!snapshot.error} onDismiss={() => setAdding(false)} restoreTarget={() => addOpener.current} className="speaker-add-dialog" aria-label="新しい話者">
      <h3>新しい話者</h3><label>表示名<input autoFocus value={newName} maxLength={200} disabled={disabled} onChange={event => setNewName(event.target.value)} /></label>

      <div className="transcript-actions"><button type="button" disabled={disabled || !!snapshot.error} onClick={() => void run(async () => {
        await ensureDraft(); queue.edit(payload => addSpeaker(analysis!, payload, "manual:" + crypto.randomUUID(), newName)); await queue.flush(); if (mounted.current) setAdding(false);
      })}>作成して保存</button>{snapshot.error && <button type="button" disabled={disabled} onClick={() => void run(async () => { await queue.retry(); if (mounted.current) setAdding(false); })}>保存を再試行</button>}</div>
    </CommonModal>

  </section>;
}
