import type { AnalysisJob, ExecutionProgress } from "./analysis-state.ts";
import type { RecordingSnapshot } from "./session.ts";
import { stageLabel, stageDetail } from "./stage-progress.ts";
import type { DataSnapshot, DataJob } from "./data-operation-state.ts";
import { displayNativePath } from "./native-path.ts";
import { bytesLabel, importLabel, type ImportSnapshot } from "./import-state.ts";
import type { ModelCleanupJob } from "./model-cleanup.ts";
import { minutesRuntimeDetail, minutesRuntimeForJob, type MinutesRuntimeState } from "./minutes-runtime-state.ts";

export interface OperationProgress {
  id: string;
  target: string;
  label: string;
  completed: number | null;
  total: number | null;
  detail?: string;
  paused?: boolean;
  kind: "backup" | "restore" | "deletion" | "audio_deletion" | "model_deletion" | "recording_save" | "model" | "audio_import" | "transcription" | "diarization" | "minutes_generation" | "voice_registration" | "voice_matching" | "speaker_completion";
  state: "queued" | "running" | "pausing" | "paused" | "interrupted";
  meetingId?: string;
  startedAtMs?: number;
  finishedAtMs?: number;
}

export const operationName = (kind: OperationProgress["kind"]) => ({ backup:"バックアップ", restore:"バックアップから復元", deletion:"会議の削除", audio_deletion:"音声の削除", model_deletion:"モデルの削除", recording_save: "録音の保存", model: "モデル準備", audio_import: "音声取り込み", transcription: "文字起こし", diarization: "話者分離", minutes_generation: "議事録生成", voice_registration: "声の登録", voice_matching: "声の照合", speaker_completion: "話者補完" })[kind];

export function dataJobProgress(job: DataJob): OperationProgress {
  const s = job.snapshot, completed = s.phase === "completed";
  const waiting = s.phase === "ready";
  const state = waiting ? "queued" : s.phase === "cancelling" ? "pausing" : ["failed", "cancelled", "attention"].includes(s.phase) ? "interrupted" : "running";
  const name = s.kind === "backup" ? "バックアップ" : "バックアップから復元";
  const label = completed ? "完了" : waiting ? "確認待ち" : s.phase === "cancelling" ? "安全な停止を待機中" : s.phase === "failed" ? "失敗" : s.phase === "cancelled" ? "取消済み" : s.phase === "attention" ? "結果の確認が必要" : stageLabel(s.progress) ?? ({ reading:"読み込み中", verifying:"検証中", reconstructing:"会議を準備中", publishing:"保存結果を確定中" } as Record<string,string>)[s.phase] ?? "準備中";
  return { id:`data:${s.token}`, kind:s.kind as "backup" | "restore", state,
    target:displayNativePath(s.backupPreview?.destination) || (s.restorePreview ? `会議 ${s.restorePreview.meetingTitles.length} 件・声` : name),
    label, startedAtMs:job.startedAtMs, finishedAtMs:job.finishedAtMs ?? undefined,
    completed:completed ? 1 : s.progress?.completed ?? null, total:completed ? 1 : s.progress?.total ?? null,
    detail:s.errorMessage ?? stageDetail(s.progress),
  };
}

export function deletionProgress(s: DataSnapshot | null): OperationProgress | null {
  if (!s?.busy || !s.token || !["deletion", "audio_deletion", "model_deletion"].includes(s.kind ?? "")) return null;
  const kind = s.kind as "deletion" | "audio_deletion" | "model_deletion";
  const stage = ["choosing", "verifying"].includes(s.phase) ? {deletion:"verifying_delete_scope",audio_deletion:"verifying_audio_delete_scope",model_deletion:"verifying_model_delete_scope"}[kind] : s.phase;
  return {id:`data:${s.token}`,kind,state:s.phase === "cancelling" ? "pausing" : "running",
    target:(kind === "model_deletion" ? s.modelDeletionPreview?.modelName : kind === "deletion" ? s.deletionPreview?.title : undefined) ?? operationName(kind),
    meetingId:kind === "deletion" ? s.deletionPreview?.meetingId : kind === "audio_deletion" ? s.audioDeletionPreview?.meetingId : undefined,
    label:s.phase === "cancelling" ? "安全な停止を待機中" : stageLabel(s.progress ?? {stage,completed:0,total:null,unit:"paths"}) ?? "削除対象を確認中",
    completed:null,total:null,detail:stageDetail(s.progress)};
}
export const operationStatus = (state: OperationProgress["state"]) => ({ queued: "待機中", running: "処理中", pausing: "停止処理中", paused: "一時停止", interrupted: "中断" })[state];
export function orderedProgress(items: OperationProgress[]): OperationProgress[] {
  const priority = { running: 0, pausing: 1, queued: 2, paused: 3, interrupted: 4 };
  const foreground = (item: OperationProgress) => item.kind === "deletion" && ["running", "pausing"].includes(item.state) ? 0 : item.kind === "recording_save" && item.state === "running" ? 1 : 2;
  return [...items].sort((a, b) => foreground(a) - foreground(b) || priority[a.state] - priority[b.state]);
}

export function progressPercent(completed: number | null, total: number | null): number | null {
  if (completed === null || total === null || !Number.isSafeInteger(completed) || !Number.isSafeInteger(total)
    || completed < 0 || total <= 0 || completed > total) return null;
  // Do not round an unfinished operation up to 100%.
  return Math.floor(completed * 100 / total);
}

export function operationElapsed(progress: OperationProgress, nowMs: number): string | undefined {
  const start = progress.startedAtMs;
  if (start === undefined || !Number.isSafeInteger(start) || start < 0 || !Number.isFinite(nowMs)) return undefined;
  const seconds = Math.floor(Math.max(0, (progress.finishedAtMs ?? nowMs) - start) / 1000);
  return `全体の経過時間 ${Math.floor(seconds / 60)}分${seconds % 60}秒`;
}

export function importProgress(snapshot: ImportSnapshot | null): OperationProgress | null {
  if (!snapshot?.busy) return null;
  const saving = snapshot.phase === "saving" ? snapshot.progress : null;
  const creatingWav = saving?.stage === "import_creating_wav" && saving.unit === "frames";
  const completed = creatingWav ? saving.completed : snapshot.completed;
  const total = creatingWav ? saving.total : snapshot.phase === "copying" ? snapshot.sourceBytes : snapshot.phase === "converting" ? snapshot.info?.frames ?? null : null;
  const known = progressPercent(completed, total) !== null;
  return {
    id: `import:${snapshot.token ?? "selection"}`, target: snapshot.fileName ?? "音声取り込み",
    kind: "audio_import", state: snapshot.phase === "waiting" ? "queued" : snapshot.phase === "cancelling" ? "pausing" : "running",
    label: stageLabel(saving) ?? importLabel(snapshot.phase), completed: known ? completed : null, total: known ? total : null,
    detail: known ? snapshot.phase === "copying" ? `${bytesLabel(completed)} / ${bytesLabel(total)}` : `${completed.toLocaleString("ja-JP")} / ${total!.toLocaleString("ja-JP")} フレーム` : undefined,
  };
}

export function recordingSaveProgress(snapshot: RecordingSnapshot | null, title?: string): OperationProgress | null {
  if (!snapshot || !["stopping", "saving"].includes(snapshot.phase) || !snapshot.sessionId || !snapshot.meetingId) return null;
  return {
    id: `recording_save:${snapshot.sessionId}`, target: title || "録音した会議",
    kind: "recording_save", state: "running", meetingId: snapshot.meetingId,
    label: snapshot.phase === "stopping" ? "録音を停止中" : stageLabel(snapshot.progress) ?? "録音を保存中",
    completed: null, total: null,
    detail: stageDetail(snapshot.progress) ?? "アプリの終了時は、保存完了を待ちます。",
  };
}

export function jobProgress(job: AnalysisJob, target: string, meetingId?: string, minutesRuntime?: MinutesRuntimeState): OperationProgress | null {
  if (!["transcription", "diarization", "minutes_generation", "voice_registration", "voice_matching", "speaker_completion"].includes(job.kind) || !["queued", "running", "pausing", "paused", "interrupted"].includes(job.state)) return null;
  const kind = job.kind as OperationProgress["kind"], state = job.state as OperationProgress["state"];
  const name = operationName(kind);
  if (kind === "minutes_generation") {
    const runtime = minutesRuntimeForJob(job, minutesRuntime);
    const known = job.totalUnits !== null && progressPercent(job.completedUnits, job.totalUnits) !== null;
    const allUnitsSaved = known && job.completedUnits === job.totalUnits;
    const phase = state === "running" ? allUnitsSaved ? "結果を保存中" : "解析中" : operationStatus(state);
    const count = known ? `${job.completedUnits} / ${job.totalUnits}` : "";
    return {
      id: `job:${job.id}`, target, kind, state, meetingId, startedAtMs: job.createdAt,
      label: `${name} · ${phase}${count ? ` ${count}` : ""}`,
      completed: allUnitsSaved ? 99 : known ? 1 + 5 * job.completedUnits + (runtime?.reached ?? 0) : null,
      total: allUnitsSaved ? 100 : known ? 1 + 5 * job.totalUnits! : null,
      paused: state === "paused" || state === "interrupted",
      detail: minutesRuntimeDetail(job, runtime?.current) ?? (count ? `${count} 処理単位完了` : undefined),
    };
  }
  if (kind === "transcription" && job.whisperWholeInput) {
    const progress = job.state === "running" ? job.executionProgress : null;
    const labels: Partial<Record<ExecutionProgress["phase"], string>> = {
      preparing: "入力を検証中",
      whisper_loading: "モデルを読み込み中",
      whisper_reading: "音声を読み込み中",
      whisper_preprocessing: "音声を前処理中",
      whisper_decoding: "認識中",
      whisper_verifying: "結果を検証中",
      whisper_saving: "結果を保存中",
    };
    const measuring = progress && ["whisper_reading", "whisper_decoding"].includes(progress.phase)
      && progressPercent(progress.phaseCompleted, progress.phaseTotal) !== null;
    const paused = job.state === "paused" || job.state === "interrupted";
    const label = progress && labels[progress.phase] || operationStatus(state);
    return {
      id: `job:${job.id}`, target, kind, state, meetingId, startedAtMs: job.createdAt,
      label: `文字起こし · ${label}`, paused,
      completed: measuring ? progress.phaseCompleted : null,
      total: measuring ? progress.phaseTotal : null,
      detail: paused ? "再開すると最初から文字起こしします。" : undefined,
    };
  }
  if(kind==="transcription" && job.state==="running" && ["loading","preparing"].includes(job.executionProgress?.phase??"")) {
    return {id:`job:${job.id}`,target,kind,state,meetingId,startedAtMs:job.createdAt,label:job.executionProgress?.phase==="loading"?"文字起こし · モデルを読み込み中":"文字起こし · モデルを検証中",completed:null,total:null};
  }
  if (kind === "transcription" && state === "running" && job.executionProgress?.phase === "reazon_continuous") {
    const p = job.executionProgress;
    return {
      id: `job:${job.id}`, target, kind, state, meetingId, startedAtMs: job.createdAt,
      label: p.completed === p.total ? "文字起こし · 結果を保存中" : "文字起こし · 発話を認識中",
      completed: p.completed, total: p.total,
      detail: `${p.completed.toLocaleString("ja-JP")} / ${p.total.toLocaleString("ja-JP")} フレーム · 発話 ${p.phaseCompleted.toLocaleString("ja-JP")} 件確定`,
    };
  }
  if((kind==="voice_matching" || kind==="voice_registration") && job.state==="running" && job.executionProgress) {
    const p=job.executionProgress;
    const matching=p.phase==="matching";
    return {id:`job:${job.id}`,target,kind,state,meetingId,startedAtMs:job.createdAt,
      label:matching?`人物を照合 ${p.phaseCompleted}／${p.phaseTotal}話者`:p.phase==="saving"?"声の照合結果を保存中":"声の参照音声を準備中",
      completed:matching?p.phaseCompleted:null,total:matching?p.phaseTotal:null};
  }
  if (kind === "speaker_completion") {
    const p = job.executionProgress;
    const valid = job.state === "running" && p && ["preparing", "references", "matching", "saving"].includes(p.phase)
      && [p.completed, p.total, p.phaseCompleted, p.phaseTotal].every(v => Number.isSafeInteger(v) && v >= 0)
      && p.total > 0 && p.completed < p.total && p.phaseCompleted <= p.phaseTotal;
    const completionLabels: Partial<Record<ExecutionProgress["phase"], string>> = { preparing: "準備中", references: "参照音声を準備中", matching: "発言照合中", saving: "結果を保存中" };
    const stage = (valid && completionLabels[p.phase]) || operationStatus(state);
    const detail = valid ? p.phase === "references" ? `参照音声 ${p.phaseCompleted}／${p.phaseTotal}区間`
      : p.phase === "matching" ? `発言照合 ${p.phaseCompleted}／${p.phaseTotal}件` : undefined : undefined;
    return { id: `job:${job.id}`, target, label: `${name} · ${stage}`, kind, state, meetingId,
      startedAtMs: job.createdAt, paused: ["paused", "interrupted"].includes(state),
      completed: valid && (p.phase === "references" || p.phase === "matching") ? p.phaseCompleted : null,
      total: valid && (p.phase === "references" || p.phase === "matching") ? p.phaseTotal : null, detail };
  }
  const paused = ["paused", "interrupted"].includes(job.state);
  const status = operationStatus(state);
  const known = progressPercent(job.completedUnits, job.totalUnits) !== null;
  const finishing = job.state === "running" && known && job.completedUnits === job.totalUnits;
  const unit = job.kind === "transcription" ? "区間" : "処理単位";
  const count = known ? `${job.completedUnits} / ${job.totalUnits} ${unit}完了` : "";
  const counting = known && kind !== "diarization" && !finishing;
  return {
    id: `job:${job.id}`, target, label: `${name} · ${finishing ? "結果を保存中" : status}`,
    kind, state, meetingId, startedAtMs: job.createdAt,
    completed: counting ? job.completedUnits : null, total: counting ? job.totalUnits : null, paused,
    detail: kind==="diarization"?"会議全体の音声を処理しています。" : [count, kind === "transcription" && known ? "約2分の音声区間が完了するごとに更新" : ""].filter(Boolean).join(" · "),
  };
}

export interface TransferProgress { receivedBytes: number; totalBytes: number }
export function acceptTransferProgress(current: TransferProgress | null, value: unknown, operationId: string, recipeHash: string, expectedTotal: number): TransferProgress | null {
  if (!value || typeof value !== "object") return current;
  const next = value as TransferProgress & { operationId: string; recipeHash: string; reset?: boolean };
  if (next.operationId !== operationId || next.recipeHash !== recipeHash || next.totalBytes !== expectedTotal
    || progressPercent(next.receivedBytes, next.totalBytes) === null
    || (next.receivedBytes < (current?.receivedBytes ?? 0) && next.reset !== true)) return current;
  return { receivedBytes: next.receivedBytes, totalBytes: next.totalBytes };
}

export function modelProgress(target: string, stage: string | undefined, transfer: TransferProgress | null, state: "running" | "queued" | "paused" | "interrupted" | "recovering" = "running", startedAtMs?: number): OperationProgress {
  if (state === "paused") return {
    id: "model-preparation", target, kind: "model", state, startedAtMs, paused: true,
    label: "録音・保存のため一時停止中", completed: transfer?.receivedBytes ?? null, total: transfer?.totalBytes ?? null,
    detail: "録音の保存処理が終わると自動で再開します。",
  };
  if (state === "recovering") return {
    id: "model-preparation", target, kind: "model", state: "running", startedAtMs,
    label: "モデル準備 · 再試行を準備中", completed: null, total: null, paused: false,
    detail: "アプリが自動で処理結果を確認しています。",
  };
  if (state !== "running") return {
    id: "model-preparation", target, kind: "model", state, startedAtMs,
    label: state === "queued" ? "モデル準備 · AI処理の完了待ち" : "モデル準備 · 状態の確認が必要",
    completed: null, total: null, paused: state === "interrupted",
    detail: state === "queued" ? "実行中のAI処理が終わると自動で続行します。" : "準備の結果を自動で確認します。",
  };
  if (stage === "cleanup") return {
    id: "model-preparation", target, kind: "model", state, startedAtMs,
    label: "重複モデルを整理中", completed: null, total: null,
    detail: "完了後に録音・音声取り込みを開始できます",
  };
  const verifying = stage === "download" && transfer !== null && transfer.receivedBytes === transfer.totalBytes;
  const label = verifying ? "取得済み · 展開・検証中" : ({ download: "モデルを準備中（取得・再利用）", place: "モデルを配置中", place_verify: "配置したモデルを検証中", check: "モデルの動作を確認中", preview: "使用設定を確認中", apply: "モデルの使用設定を保存中" } as Record<string, string>)[stage ?? ""] ?? "モデルを準備中";
  const counting = stage === "download" && !verifying;
  return {
    id: "model-preparation", target, label, startedAtMs,
    kind: "model", state: "running",
    completed: counting ? transfer?.receivedBytes ?? null : null, total: counting ? transfer?.totalBytes ?? null : null,
    detail: stage === "download" && transfer ? `${bytesLabel(transfer.receivedBytes)} / ${bytesLabel(transfer.totalBytes)}${verifying ? " 取得済み（100%）" : ""}` : undefined,
  };
}

export function modelCleanupProgress(job: ModelCleanupJob, startedAtMs = job.startedAtMs): OperationProgress {
  return { ...modelProgress(job.target, "cleanup", null, "running", startedAtMs), id: `model:${job.id}` };
}

/** UI-only progress; never authorizes commands or establishes success. */
export class ProgressRegistry {
  private owners = new Map<string, OperationProgress[]>();
  private snapshot: OperationProgress[] = [];
  private listeners = new Set<() => void>();
  private readSnapshot: { state: "loading" | "ready" | "error"; message: string } = { state: "loading", message: "" };
  getSnapshot = () => this.snapshot;
  getReadSnapshot = () => this.readSnapshot;
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  set(owner: string, items: OperationProgress[]) {
    if (JSON.stringify(this.owners.get(owner) ?? []) === JSON.stringify(items)) return;
    if (items.length) this.owners.set(owner, items); else this.owners.delete(owner);
    this.snapshot = [...this.owners.values()].flat();
    this.listeners.forEach(listener => listener());
  }
  private readSources = new Map<string, string | null>([["analysis", null]]);
  setReadStatus(error: string | null, owner = "analysis") {
    this.readSources.set(owner, error);
    const sources = [...this.readSources.values()];
    error = sources.filter((v): v is string => !!v).join("\n") || (sources.some(v => v === null) ? null : "");
    const state = error === null ? "loading" : error ? "error" : "ready";
    const message = error ?? "";
    if (this.readSnapshot.state === state && this.readSnapshot.message === message) return;
    this.readSnapshot = { state, message };
    this.listeners.forEach(listener => listener());
  }
}
