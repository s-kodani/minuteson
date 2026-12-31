import { withJobProgress } from "./analysis-state";
import { invoke, isTauri } from "./ipc.ts";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ToastNotice, toasts } from "./toast";
import { toastKey } from "./toast-state";
import { JobNotificationTracker, followUpLabel, jobFailureDetail, jobGroup, jobName, noticeName, verifiedFollowUp, verifiedJobOutput, type JobNotice, type NotificationJob } from "./job-notification-state";
import { usePublishJobReadStatus, usePublishProgress } from "./operation-progress";
import { observeMinutesRuntime, reconcileMinutesRuntime, type MinutesRuntimeState } from "./minutes-runtime-state";
import { acceptDiarizationRuntime, diarizationRuntimeProgress, type DiarizationRuntime } from "./diarization-runtime-state";
import { jobProgress } from "./operation-progress-state";
import { minutesAdmissions, minutesProgressId } from "./minutes-generation-admission";
import { transcriptionAdmissions, type AnalysisPreparation } from "./transcription-admission";
import { browserRecoveryFocus, browserSchedule } from "./snapshot-browser";
import { observeSnapshots } from "./snapshot-resource";
import { subscribeInvalidations } from "./native-snapshots";
import { useStableState } from "./stable-state";

/** One main-window owner, independent of the selected meeting or workspace.
 * Events invalidate authoritative reads; no event can publish a success. */
export function JobNotifications({ locked, onOpen }: { locked: boolean; onOpen: (meetingId: string) => Promise<void> }) {
  const localPreparations=useSyncExternalStore(transcriptionAdmissions.subscribe,transcriptionAdmissions.getSnapshot);
  const [nativePreparations,setNativePreparations]=useStableState<AnalysisPreparation[]>([]);
  const [progressJobs, setProgressJobs] = useStableState<NotificationJob[]>([]);
  const preparations=new Map(localPreparations.map(p=>[p.meetingId,p]));
  for(const p of nativePreparations) {
    const local=preparations.get(p.meetingId);
    if(!local || local.operationId===p.operationId || p.startedAtMs>=local.startedAtMs) preparations.set(p.meetingId,{...p,startedAtMs:local?.operationId===p.operationId?local.startedAtMs:p.startedAtMs});
  }
  usePublishProgress("transcription-preparation",[...preparations.values()].filter(p=>!progressJobs.some(j=>j.meetingId===p.meetingId && j.kind===(p.kind??"transcription") && (j.analysisOperation?.id===p.operationId || j.operationId===`flow:${p.operationId}:${p.kind??"transcription"}`))).map(p=>({
    id:`analysis-preparation:${p.operationId}`,meetingId:p.meetingId,target:p.meetingTitle??"会議音声",
    kind:p.kind??"transcription",state:p.phase==="waiting"?"queued":"running",startedAtMs:p.startedAtMs,
    label:({accepting:"受付中",waiting:"ほかの処理を待機中",verifying:"モデルを検証中",mix:"会議音声を準備中"} as Record<string,string>)[p.phase]??"開始準備中",
    completed:p.phase==="mix"?p.completed:null,total:p.phase==="mix"?p.total:null,
  })));
  useEffect(()=>{
    if(!isTauri())return;
    const latest=new Map<string,AnalysisPreparation>();
    const observation=observeSnapshots<unknown>({
      read:async()=>{
        const readStartedAt=Date.now();
        const rows=await invoke<AnalysisPreparation[]>("get_analysis_preparations");
        if(!Array.isArray(rows))throw Error("解析の準備状況を確認できません。");
        return {rows,readStartedAt};
      },
      subscribe:changed=>listen("analysis-preparation-changed",()=>changed(null)),
      accept:value=>{
        const {rows,readStartedAt}=value as {rows:AnalysisPreparation[];readStartedAt:number};
        const accepted=rows.map(p=>{
          const prior=latest.get(p.meetingId);
          if(prior && (p.startedAtMs<prior.startedAtMs || p.operationId===prior.operationId && p.sequence<prior.sequence))return prior;
          latest.set(p.meetingId,p);
          if(!transcriptionAdmissions.flowStarts.has(p.operationId))transcriptionAdmissions.flowStarts.set(p.operationId,p.startedAtMs);
          const start=transcriptionAdmissions.starts.get(p.meetingId);
          if(start===undefined || p.startedAtMs>start+1000)transcriptionAdmissions.starts.set(p.meetingId,p.startedAtMs);
          return p;
        });
        transcriptionAdmissions.observePreparations(accepted,readStartedAt);
        setNativePreparations(accepted);
      },
      error:()=>{}, // The authoritative job read reports connectivity errors.
      intervalMs:1000,recoveryOnly:true,invalidations:true,schedule:browserSchedule,focus:browserRecoveryFocus,
    });
    // この画面の受付は、受付後の読み取りに現れないと確認できた時点で表示を終える。
    const unsubscribe=transcriptionAdmissions.subscribe(()=>{if(transcriptionAdmissions.getSnapshot().some(p=>p.acceptedAtMs!==undefined))void observation.refresh();});
    return()=>{unsubscribe();observation.stop();};
  },[]);
  const admissionSnapshot = useSyncExternalStore(minutesAdmissions.subscribe, minutesAdmissions.getSnapshot);
  const hasListedJob = (item: { meetingId: string; operationId: string }) =>
    progressJobs.some(job => job.kind === "minutes_generation" && job.meetingId === item.meetingId && job.operationId === item.operationId);
  const admissions = admissionSnapshot.filter(item => !hasListedJob(item));
  useEffect(() => {
    for (const job of progressJobs) if (job.kind === "minutes_generation") {
      minutesAdmissions.observe(job.meetingId, [job.operationId]);
    }
  }, [progressJobs]);
  const admissionErrors = useRef(new Set<string>());
  useEffect(() => {
    const errors = new Set(admissions.filter(item => item.error).map(item => item.meetingId));
    for (const id of admissionErrors.current) if (!errors.has(id)) toasts.resolve(toastKey("minutes-admission", id));
    admissionErrors.current = errors;
  }, [admissions]);
  const preparing = admissions.filter(item => item.pending).map(item => ({
    id: minutesProgressId(item.meetingId, item.operationId), target: item.meetingTitle, meetingId: item.meetingId,
    startedAtMs: item.startedAtMs,
    kind: "minutes_generation" as const, state: "running" as const, label: "議事録生成 · 開始準備中",
    completed: null, total: null, detail: "受付結果を確認しています。ほかの画面も操作できます。",
  }));
  const [tracker] = useState(() => new JobNotificationTracker(Date.now()));
  const [notices, setNotices] = useStableState(new Map<string, JobNotice | null>());
  const [issues, setIssues] = useStableState<NotificationJob[]>([]);
  const [jobReadError, setJobReadError] = useStableState<string | null>(null);
  usePublishJobReadStatus(jobReadError);
  const [runtime, setRuntime] = useStableState(new Map<string, MinutesRuntimeState>());
  const [diarizationRuntime, setDiarizationRuntime] = useStableState(new Map<string, DiarizationRuntime>());
  const retried = new Set(progressJobs.map(job => job.retryOfJobId));
  const acceptedJobs = admissions.flatMap(item => item.job ? [{ ...item.job, meetingTitle: item.meetingTitle, analysisOperation: null }] : []);
  usePublishProgress("analysis-jobs", [...preparing, ...[...progressJobs, ...acceptedJobs].filter(job => !retried.has(job.id)).map(job => {
    const progress = jobProgress(job, job.meetingTitle, job.meetingId, runtime.get(job.id));
    if (!progress) return null;
    if (job.kind === "minutes_generation") {
      return { ...progress, id: minutesProgressId(job.meetingId, job.operationId) };
    }
    const startedAtMs = job.analysisOperation ? transcriptionAdmissions.flowStarts.get(job.analysisOperation.id) ?? job.analysisOperation.startedAtMs : progress.startedAtMs;
    return diarizationRuntimeProgress(job, { ...progress, startedAtMs }, diarizationRuntime.get(job.id));
  })]);
  const [workerError, setWorkerError] = useStableState("");
  const [reading, setReading] = useStableState(false);
  const guard = useRef({ locked, onOpen }); guard.current = { locked, onOpen };
  const refreshRef = useRef<() => Promise<void>>(async () => {});
  const open = async (id: string) => { if (!guard.current.locked) await guard.current.onOpen(id); };

  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false, proofPending = false;
    const stops: (() => void)[] = [];
    const publish = (events: JobNotice[], groups?: Set<string>, issueGroups?: Set<string>) => {
      if (disposed) return;
      setNotices(prior => {
        const next = new Map(prior);
        // Render empty owners once a problem is authoritatively resolved. A
        // dismissed toast alone never removes the retained cause below.
        for (const [key, value] of next) if (value && (groups && !groups.has(jobGroup(value.job)) || value.topic === "issue" && issueGroups && !issueGroups.has(jobGroup(value.job)))) next.set(key, null);
        for (const event of events) next.set(JSON.stringify([jobGroup(event.job), event.topic]), event);
        return next;
      });
    };
    // 「読み込み中」は解析ワーカーの通知のボタンにしか使わない。通知がないときは state を更新しない。
    let readingNow = false, workerFailed = false;
    const markReading = (value: boolean) => { readingNow = value; if (workerFailed) setReading(value); };
    const read = async (): Promise<void> => {
      markReading(true);
      try {
        const rows = await invoke<unknown>("get_analysis_notification_jobs", { watchedJobIds: tracker.watchedIds() });
        if (disposed) return;
        const state = tracker.ingest(rows);
        transcriptionAdmissions.observe(rows as NotificationJob[]);
        setProgressJobs(state.jobs);
        setRuntime(prior => {
          const next = new Map(prior);
          for (const job of state.jobs) if (job.kind === "minutes_generation") {
            const value = reconcileMinutesRuntime(next.get(job.id), job);
            if (value) next.set(job.id, value); else next.delete(job.id);
          }
          // 一覧より先に届く実行イベントも保持し、メモリ使用量に上限を設ける。
          for (const [id] of next) {
            if (next.size <= 128) break;
            next.delete(id);
          }
          return next;
        });
        setDiarizationRuntime(prior => new Map([...prior].filter(([id, value]) => state.jobs.some(job => job.id === id && job.state === "running" && job.attempt === value.attempt && job.specHash === value.specHash && job.completedUnits <= value.unitIndex))));
        setJobReadError("");
        setIssues(state.issues);
        const groups = new Set((rows as NotificationJob[]).map(jobGroup));
        publish(state.events, groups, new Set(state.issues.map(jobGroup)));
        let proofError = "";
        // Bound work to one exact-output read at a time, including when a
        // large queue completes during another view. Each proof is checked
        // against its own job; failure does not suppress other meetings.
        for (const job of state.pending) {
          if (disposed) return;
          try {
            const proof = await invoke<unknown>("get_analysis_notification_output", { jobId: job.id });
            if (disposed) return;
            const publication = verifiedJobOutput(job, proof);
            const warnings = (proof as { warnings?: string[] }).warnings ?? [];
            const event = tracker.confirmOutput(job, publication, verifiedFollowUp(job, proof));
            if(event && job.kind==="speaker_completion") event.message += `。${(proof as {warnings:string[]}).warnings.join("。")}`;
            // 話者分離の完了は、要確認の発言があっても通常の完了通知にする。要確認は会議の画面で確かめる。
            if(event && job.kind==="transcription" && warnings.length){event.message=`「${job.meetingTitle}」の${jobName(job.kind)}：完了・要確認あり。${warnings.join("。")} `;event.level="warning";event.important=true;}
            if (event) publish([event]);
          } catch (cause) { proofError ||= `「${job.meetingTitle}」の${jobName(job.kind)}の保存結果を確認できません: ${String(cause)}`; }
        }
        if (!disposed) setJobReadError(proofError);
        proofPending = !!proofError;
      } finally { if (!disposed) markReading(false); }
    };
    const observation = observeSnapshots<unknown>({
      read,
      // 処理の変化は analysis-job-changed の後、200ms以内に analysis-records-changed でも届くため、まとめて1回読む。
      subscribe: async changed => {
        let timer: number | undefined;
        const stop = await subscribeInvalidations(["analysis-job-changed", "analysis-version-changed", "meetings-changed", "analysis-records-changed"], () => {
          timer ??= window.setTimeout(() => { timer = undefined; changed(null); }, 250);
        });
        return () => { window.clearTimeout(timer); stop(); };
      },
      accept: () => {},
      error: cause => setJobReadError(String(cause)),
      unsettled: () => proofPending,
      intervalMs: 3000, settledIntervalMs: 30000, recoveryOnly: true, invalidations: true, schedule: browserSchedule, focus: browserRecoveryFocus,
    });
    const refresh = async () => { await observation.refresh(); };
    refreshRef.current = refresh;
    void listen<unknown>("analysis-job-progress", event => {
      if (!disposed) setProgressJobs(prior => withJobProgress(prior, event.payload));
    }).then(stop => { if (disposed) stop(); else stops.push(stop); }).catch(() => {});
    void listen<unknown>("minutes-runtime-progress", event => {
      if (disposed) return;
      setRuntime(prior => {
        const id = (event.payload as { jobId?: unknown } | null)?.jobId;
        if (typeof id !== "string") return prior;
        const accepted = observeMinutesRuntime(prior.get(id), event.payload);
        if (!accepted || accepted === prior.get(id)) return prior;
        const next = new Map(prior); next.set(id, accepted);
        if (next.size > 128) next.delete(next.keys().next().value!);
        return next;
      });
    }).then(stop => { if (disposed) stop(); else stops.push(stop); }).catch(() => {});
    void listen<unknown>("diarization-runtime-progress", event => {
      if (disposed) return;
      setDiarizationRuntime(prior => {
        const id = (event.payload as Partial<DiarizationRuntime> | null)?.jobId;
        if (typeof id !== "string") return prior;
        const accepted = acceptDiarizationRuntime(prior.get(id), event.payload);
        if (!accepted || accepted === prior.get(id)) return prior;
        const next = new Map(prior); next.set(id, accepted);
        if (next.size > 128) next.delete(next.keys().next().value!);
        return next;
      });
    }).then(stop => { if (disposed) stop(); else stops.push(stop); }).catch(() => {});
    void listen<unknown>("analysis-worker-error", event => {
      if (!disposed) { workerFailed = true; setReading(readingNow); setWorkerError(typeof event.payload === "string" && event.payload ? event.payload : "解析ワーカーから異常の通知がありました。再起動後にジョブ状態を確認してください。"); void refresh(); }
    }).then(stop => { if (disposed) stop(); else { stops.push(stop); void refresh(); } }).catch(() => {});
    return () => { disposed = true; observation.stop(); stops.forEach(stop => stop()); refreshRef.current = async () => {}; };
  }, [tracker]);

  const retryRead = async () => { if (!guard.current.locked) await refreshRef.current(); };
  return <>
    {admissions.filter(item => item.error).map(item => <ToastNotice key={item.operationId} scope="minutes-admission" type={item.meetingId}
      message={`「${item.meetingTitle}」の議事録生成の受付を確認できません：${item.error}`} level="error" meetingId={item.meetingId}
      action={{ kind: "open", label: "会議を開く", disabled: locked, run: () => open(item.meetingId) }} />)}
    {[...notices].filter(([, event])=>event?.topic!=="issue").map(([key, event]) => <ToastNotice key={key} scope="analysis-notifications" type={key} meetingId={event?.job.meetingId} message={event?.message ?? ""} level={event?.level} important={event?.important} eventId={event?.eventId} action={event ? { kind: "open", label: "会議を開く", disabled: locked, run: () => open(event.job.meetingId) } : undefined} />)}
    <ToastNotice scope="analysis-notifications" type="worker" message={workerError ? `解析ワーカー：${workerError}` : ""} level="error" important action={{kind:"retry",label:"状態を再読込",disabled:locked||reading,run:retryRead}} />
    {issues.map(job=><JobIssue key={job.id} job={job} locked={locked} onOpen={open} historical={![...notices.values()].some(event=>event?.topic==="issue"&&event.job.id===job.id)}/>)}
  </>;
}

function JobIssue({job,locked,onOpen,historical}:{job:NotificationJob;locked:boolean;onOpen:(id:string)=>Promise<void>;historical:boolean}){
  useEffect(()=>()=>toasts.resolve(toastKey("analysis-issues",job.id)),[job.id]);
  return <ToastNotice scope="analysis-issues" type={job.id} level={job.state==="failed"?"error":"warning"} important historyOnly={historical} meetingId={job.meetingId}
    eventId={JSON.stringify([job.id,job.updatedAt,job.state,job.errorCode])}
    message={`「${job.meetingTitle}」の${noticeName(job)}：${job.state==="failed"?"失敗":"中断"}。 ${followUpLabel(job)}${jobFailureDetail(job.errorCode)}`}
    action={{kind:"open",label:"会議を開く",disabled:locked,run:()=>onOpen(job.meetingId)}}/>;
}
