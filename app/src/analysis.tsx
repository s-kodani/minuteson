import { createPortal } from "react-dom";
import { RowMenu } from "./row-menu";
import { IconButton } from "./action-icon";
import { invoke, isTauri } from "./ipc.ts";
import { subscribeInvalidations } from "./native-snapshots";
import { observeInvalidations } from "./snapshot-resource";
import { browserFocus, browserSchedule } from "./snapshot-browser";
import { useEffect, useRef, useState } from "react";
import { flushPendingEdits, TranscriptOperationBusy } from "./draft-save";
import { IssueNotice } from "./toast";
import type { AnalysisFlow } from "./analysis-flow-state";
import { useActionConfirmation } from "./confirmation-service";
import { SavedEditsCancelled, withConfirmedEdits } from "./confirmed-action";
import type { RegenerationRequest, RegenerationTarget, SeparationRequest } from "./transcription-regeneration";
import { diarizationBackend, diarizationInstalled, type DiarizationPreferences } from "./diarization-state";
import { transcriptionAdmissions } from "./transcription-admission";
import { LoadingOverlay } from "./loading-overlay";
import { errorMessage } from "./app-error";
import { useStableState } from "./stable-state";
import { canPauseJob, isActiveJobState, isStoppedJobState } from "./job-states.ts";

type Step = "文字起こし" | "話者分離";
type MeetingRead = <T>(step: "get_meeting" | "list_meetings", work: () => Promise<T>) => Promise<T>;

/** Meeting actions contain no model settings, candidate review or adoption.
 * Native recording/import completion starts the global-settings transcription.
 * Speaker separation runs only when the user asks for it.
 */
export function AnalysisPanel({ meetingId, meetingTitle, hasTranscript = false, recorded, audioDeleted, recordingActive, locked, visible, onHeadChanged, withSavedEdits, onReplaceGenerated, publicationReadStatus, onGenerationStarted, onOpenModels, actionsHost }: {
  meetingId: string; meetingTitle: string; hasTranscript?: boolean; recorded: boolean; audioDeleted: boolean | null; recordingActive: boolean; locked: boolean; visible: boolean;
  onHeadChanged: (read: MeetingRead) => Promise<void>; withSavedEdits: (action: () => void | Promise<void>) => Promise<void | "cancelled">;
  onReplaceGenerated: (flow: AnalysisFlow) => Promise<void>;
  publicationReadStatus?: string;
  onGenerationStarted?: () => void;
  onOpenModels?: () => void | Promise<void>;
  actionsHost?: HTMLElement | null;
}) {
  const [flow, setFlow] = useStableState<AnalysisFlow | null>(null);
  const [error, setError] = useState<{ label: Step; message: string } | null>(null), [busy, setBusy] = useState(false);
  const [refreshError, setRefreshError] = useStableState("");
  const [flowHistoryOnly, setFlowHistoryOnly] = useStableState(true);
  const completed = useRef<string | null>(null), running = useRef(false);
  const regeneration = useRef<RegenerationRequest | null>(null);
  const separation = useRef<SeparationRequest | null>(null);
  const sourceAvailable = useRef(audioDeleted === false); sourceAvailable.current = audioDeleted === false;
  const sourceReason = audioDeleted === true ? "音声は削除済みです。" : audioDeleted === null ? "音声の状態を確認しています。" : undefined;
  const confirm = useActionConfirmation(false);
  const alive = useRef(true);
  const refreshRef = useRef(async () => {});
  useEffect(() => {
    alive.current = true;
    if (!isTauri()) return;
    let disposed = false;
    let previousFlow: string | undefined;
    const failures = new Map<string, string>();
    // 文字起こし欄が操作中で反映を待つ結果がある間は、確認を続ける。
    let waiting = false;
    const diagnose = async <T,>(
      step: Parameters<MeetingRead>[0] | "subscribe_analysis_events" | "get_analysis_flow" | "flush_pending_transcript_edits",
      work: () => Promise<T>,
    ): Promise<T> => {
      try {
        const value = await work();
        failures.delete(step);
        return value;
      } catch (cause) {
        const message = (cause instanceof Error ? cause.message : errorMessage(cause)).trim().slice(0, 1024) || "詳細なし";
        if (!disposed && failures.get(step) !== message) {
          failures.set(step, message);
          void invoke("record_meeting_open_failure", { meetingId, step, message }).catch(() => {});
        }
        throw cause;
      }
    };
    const resource = observeInvalidations({
      read: async () => {
          const next = await diagnose("get_analysis_flow", () => invoke<AnalysisFlow | null>("get_analysis_flow", { meetingId }));
          if (disposed) return;
          // The first read is saved history, not a newly failed operation.
          // Only changes observed while this view is open announce a toast.
          const receipt = JSON.stringify([next?.id, next?.lockVersion, next?.errorMessage]);
          if (previousFlow === undefined) setFlowHistoryOnly(true);
          else if (previousFlow !== receipt) setFlowHistoryOnly(false);
          previousFlow = receipt;
          waiting = false;
          setFlow(next);
          const output = next?.stage === "review" ? next.diarizationJob?.outputAnalysisId ?? next.transcriptionJob?.outputAnalysisId : null;
          if (output && completed.current !== output) {
            const ready = await diagnose("flush_pending_transcript_edits", async () => {
              try { await flushPendingEdits("transcription"); return true; }
              catch (cause) {
                if (cause instanceof TranscriptOperationBusy) return false;
                throw cause;
              }
            });
            if (disposed) return;
            if (!ready) {
              // The read succeeded. Retry the pending output on the next refresh
              // without remounting an editor that is still applying an operation.
              waiting = true;
              setRefreshError("");
              return;
            }
            await onHeadChanged(diagnose);
            if (disposed) return;
            completed.current = output;
          }
          // A recovered read clears only read failures, never an action error.
          // Otherwise a late failed poll survives a successful new generation.
          setRefreshError("");
      },
      // 一時停止・取消などの受付は、解析の表の変化として届く。
      subscribe: notify => diagnose("subscribe_analysis_events", () => subscribeInvalidations(["analysis-flow-changed", "analysis-job-changed", "analysis-records-changed"], notify)),
      error: cause => { if (!disposed) setRefreshError(String(cause)); },
      unsettled: () => waiting,
      intervalMs: 3000, schedule: browserSchedule, focus: browserFocus,
    });
    refreshRef.current = async () => { await resource.refresh(); };
    return () => { alive.current = false; disposed = true; resource.stop(); };
  }, [meetingId]);
  const run = async (label: Step, action: () => Promise<void>, allowDuringRecording = false) => {
    if (running.current || locked || recordingActive && !allowDuringRecording) return;
    running.current = true; setBusy(true); setError(null);
    try { await withConfirmedEdits(withSavedEdits, action); await refreshRef.current(); }
    catch (cause) { if (!(cause instanceof SavedEditsCancelled)) setError({ label, message: String(cause) }); }
    finally { running.current = false; setBusy(false); }
  };
  const active = flow?.stage === "diarization" ? flow.diarizationJob : flow?.transcriptionJob;
  const pending = !!flow && !flow.replacementReady && ["pending", "transcription", "diarization"].includes(flow.stage);
  // A lost acknowledgement is resolved by reading the accepted flow. The same
  // intent and operation ID are retained while acceptance stays unknown.
  const submit = async <T extends RegenerationRequest>(pendingRequest: { current: T | null }, request: T, kind: "transcription" | "diarization", send: (request: T) => Promise<unknown>) => {
    if (!sourceAvailable.current) return;
    transcriptionAdmissions.begin(meetingId, meetingTitle, request.operationId, kind);
    if (kind === "transcription") onGenerationStarted?.();
    try { await send(request); pendingRequest.current = null; }
    catch (cause) {
      transcriptionAdmissions.clear(meetingId,request.operationId);
      try {
        const saved = await invoke<AnalysisFlow | null>("get_analysis_flow", { meetingId });
        if (saved?.id === request.operationId && saved.meetingId === meetingId) {
          pendingRequest.current = null; return;
        }
        // The pre-confirmation flow still owns this meeting: admission never
        // committed. A later explicit attempt may read a fresh target/model.
        if (saved?.id === request.expected.flow?.id || !saved && !request.expected.flow) pendingRequest.current = null;
      } catch { /* Unknown acceptance: retain the same intent, never mint another ID. */ }
      throw cause;
    }
    finally {transcriptionAdmissions.end(meetingId,request.operationId);}
  };
  // True when the retained intent was already accepted or has been sent again.
  const resumeIntent = async <T extends RegenerationRequest>(pendingRequest: { current: T | null }, kind: "transcription" | "diarization", send: (request: T) => Promise<unknown>) => {
    const request = pendingRequest.current;
    if (!request) return false;
    const accepted = await invoke<AnalysisFlow | null>("get_analysis_flow", { meetingId });
    if (accepted?.id === request.operationId) pendingRequest.current = null;
    else await submit(pendingRequest, request, kind, send);
    return true;
  };
  const sendRegeneration = (request: RegenerationRequest) => invoke("regenerate_transcription", { request });
  const sendSeparation = (request: SeparationRequest) => invoke("separate_speakers", { request });
  const speakersSeparated = () => invoke<boolean>("get_speakers_separated", { meetingId });
  const regenerate = (initial = false) => run("文字起こし", async () => {
    if (!sourceAvailable.current) return;
    if (await resumeIntent(regeneration, "transcription", sendRegeneration)) return;
    const expected = await invoke<RegenerationTarget>("get_transcription_regeneration_target", { meetingId });
    const separated = !initial && await speakersSeparated();
    const outcome = await confirm({ title: initial ? "文字起こしを生成" : "文字起こしを再生成", target: `会議「${meetingTitle}」`,
      ...(initial ? { message: "全体設定のモデルで文字起こしを生成します。" } : {
        message: "全体設定のモデルで、文字起こしをやり直します。",
        details: [
          { label: "置き換わるもの", text: "本文と話者（手で直した内容を含む）" },
          ...(separated ? [{ label: "話者の割り当て", text: "保存済みの区間と名前を使用" }] : []),
          { label: "変わらないもの", text: "議事録" },
        ],
        notes: ["失敗した場合は、今の内容を残します。", "処理中に編集した場合は、置き換える前に確認します。"],
      }),
      confirmLabel: initial ? "文字起こしを生成" : "文字起こしを再生成", validate: () => alive.current && sourceAvailable.current,
      action: async () => { regeneration.current = { meetingId, operationId: crypto.randomUUID(), expected }; },
    });
    // Finish the confirmation before admission so a slow IPC response cannot
    // keep its native modal open. run() still owns errors and duplicate guards.
    if (outcome === "completed" && regeneration.current) await submit(regeneration, regeneration.current, "transcription", sendRegeneration);
  });
  const separate = async () => {
    let openModels = false;
    await run("話者分離", async () => {
      if (!sourceAvailable.current) return;
      if (await resumeIntent(separation, "diarization", sendSeparation)) return;
      const engine = (await invoke<{ payload: DiarizationPreferences }>("get_diarization_preferences")).payload.standard;
      if (!diarizationInstalled(engine)) {
        openModels = await confirm({ title: "話者分離のモデルが必要です", target: `会議「${meetingTitle}」`,
          message: "話者分離のモデルが未導入のため、実行できません。設定のローカルAIでモデルをダウンロードして使用してから、もう一度「話者分離を実行」を押してください。",
          confirmLabel: "モデルの設定を開く", action: async () => {} }) === "completed";
        return;
      }
      const maxSpeakers = diarizationBackend(await invoke("get_diarization_backends"), engine).maxRequestedSpeakers;
      const expected = await invoke<RegenerationTarget>("get_transcription_regeneration_target", { meetingId });
      const separated = await speakersSeparated();
      const outcome = await confirm({ title: separated ? "話者分離をやり直す" : "話者分離を実行", target: `会議「${meetingTitle}」`,
        ...(separated ? {
          message: "新しい話者分離の結果で、話者を割り当て直します。",
          details: [
            { label: "置き換わるもの", text: "自動で割り当てた話者と、その話者名" },
            { label: "変わらないもの", text: "手で設定した話者、「話者不明」にした発言、本文、議事録" },
          ],
        } : { message: "全体設定のモデルで話者を分け、発言に割り当てます。手で設定した話者は残します。本文と議事録は変更しません。" }),
        // 人数を指定できないモデルでは、人数の欄を出さない。
        ...(maxSpeakers === null ? {} : { speakerCount: null, speakerCountMax: maxSpeakers }), confirmLabel: separated ? "置き換えて実行" : "話者分離を実行", validate: () => alive.current && sourceAvailable.current,
        action: async (numSpeakers = null) => { separation.current = { meetingId, operationId: crypto.randomUUID(), expected, numSpeakers }; },
      });
      if (outcome === "completed" && separation.current) await submit(separation, separation.current, "diarization", sendSeparation);
    });
    // Opening settings is a navigation, so it waits until the edit barrier is released.
    if (openModels) await onOpenModels?.();
  };
  // 以前の版の工程は、話者分離の段階を持つ。
  const separating = flow?.stage === "diarization";
  const jobName = separating ? "話者分離" : "生成";
  const jobStep: Step = separating ? "話者分離" : "文字起こし";
  const jobAction = (command: "pause_analysis_job" | "resume_analysis_job") => {
    if (!active || command === "resume_analysis_job" && !sourceAvailable.current) return;
    void run(jobStep, async () => { await invoke(command, { jobId: active.id }); }, command !== "resume_analysis_job");
  };
  const cancelJob = () => {
    if (!active) return;
    const jobId = active.id;
    void run(jobStep, async () => {
      await confirm({ title: separating ? "話者分離を取り消す" : "文字起こし生成を取り消す", target: `会議「${meetingTitle}」`,
        message: separating ? "話者分離を取り消します。保存済みの文字起こしと話者の割り当て、議事録は保持します。" : "文字起こしの生成を取り消します。保存済みの文字起こしと編集内容、議事録は保持します。", confirmLabel: separating ? "話者分離を取り消す" : "生成を取り消す",
        action: async () => {
          const current = await invoke<AnalysisFlow | null>("get_analysis_flow", { meetingId });
          const currentJob = current?.stage === "diarization" ? current.diarizationJob : current?.transcriptionJob;
          if (current?.id !== flow?.id || currentJob?.id !== jobId || !isActiveJobState(currentJob.state)) {
            throw Error("生成の状態が変わりました。現在の状態を確認して、もう一度操作してください。");
          }
          await invoke("cancel_analysis_job", { jobId });
        },
      });
    }, true);
  };
  const redoDisabled = locked || busy || recordingActive || !recorded || pending || audioDeleted !== false;
  const actions = <>
      {!hasTranscript && (!flow || ["configuration", "attention"].includes(flow.stage) && !flow.replacementRequested) && <button type="button" title={sourceReason} disabled={locked || busy || recordingActive || !recorded || audioDeleted !== false} onClick={() => void regenerate(true)}>文字起こしを生成</button>}
      {hasTranscript
        ? <span className="analysis-redo" title={sourceReason}><RowMenu label="解析の実行" text="解析の実行" disabled={redoDisabled}>
          <button type="button" role="menuitem" disabled={redoDisabled} onClick={() => void regenerate()}>文字起こしを再生成</button>
          <button type="button" role="menuitem" disabled={redoDisabled} onClick={() => void separate()}>話者分離を実行</button>
        </RowMenu></span>
        : (flow?.stage === "review" || flow?.replacementRequested || regeneration.current) && <button type="button" title={sourceReason} disabled={redoDisabled} onClick={() => void regenerate()}>文字起こしを再生成</button>}
      {flow?.replacementReady && <button type="button" disabled={locked || busy || recordingActive} onClick={() => void onReplaceGenerated(flow)}>生成結果に置き換える</button>}
      {pending && active && isActiveJobState(active.state) && <div className="analysis-actions">
        {canPauseJob(active.state) && <IconButton label={`${jobName}を一時停止`} icon="pause" disabled={locked || busy} onClick={() => jobAction("pause_analysis_job")} />}
        {isStoppedJobState(active.state) && <button type="button" title={sourceReason} disabled={locked || busy || recordingActive || audioDeleted !== false} onClick={() => jobAction("resume_analysis_job")}>{jobName}を再開</button>}
        <IconButton label={`${jobName}を取り消す`} icon="close" disabled={locked || busy} onClick={cancelJob} />
      </div>}
  </>;
  return <>
    {visible && flow?.transcriptionJob?.errorCode === "transcription_legacy_hints_removed" &&
      <p role="status">{flow.errorMessage ?? "アプリの更新で以前の文字起こし条件が使えなくなりました。会議の音声から文字起こしを新しく実行してください。"}</p>}
    <IssueNotice scope={meetingId} type="analysis-operation" label={error?.label ?? (flow?.speakerSeparation ? "話者分離" : "文字起こし")} message={error?.message ?? flow?.errorMessage} historyOnly={!error && flowHistoryOnly} />
    <LoadingOverlay active={visible && !!refreshError} label="文字起こしの状態を確認中です。" />
    {visible && (flow?.readyToPublish || flow?.replacementReady) && publicationReadStatus && <p role="status">{publicationReadStatus}</p>}
    {actionsHost ? createPortal(actions, actionsHost) : <div className="analysis-actions">{actions}</div>}
  </>;
}
