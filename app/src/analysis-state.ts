import type { JobKind, JobState, PauseReason } from "./generated/contracts";
import type { VadOptions } from "./vad-state.ts";
export interface EnginePreferences {
  vadOptions?: VadOptions;
  executablePath: string;
  modelPath: string;
  vadModelPath: string | null;
  threads: number;
  useGpu: boolean;
  backend?: { id: string; files: Record<string, string> };
}

export interface AnalysisPreferences {
  standard: EnginePreferences;
  highAccuracy: EnginePreferences;
}

export interface MinutesSource {
  currentId: string | null;
  contentHash: string | null;
  meetingLockVersion: number;
  draft: { id: string; lockVersion: number } | null;
}

export interface ExecutionProgress {
  phase: "loading" | "preparing" | "references" | "matching" | "saving" | "reazon_continuous";
  completed: number;
  total: number;
  phaseCompleted: number;
  phaseTotal: number;
}
export interface AnalysisJob {
  executionProgress?: ExecutionProgress | null;
  whisperWholeInput?: boolean;
  createdAt?: number;
  updatedAt?: number;
  id: string;
  kind: JobKind;
  state: JobState;
  completedUnits: number;
  totalUnits: number | null;
  errorCode: string | null;
  outputAnalysisId: string | null;
  pauseReason: PauseReason | null;
  specHash: string;
  retryOfJobId: string | null;
  attempt: number;
}

/** 進み具合だけの通知（`analysis-job-progress`）を、手元の同じ処理へ反映する。
 *  一覧にない処理や状態の違う通知は、状態の変化の通知と読み直しで扱うので使わない。 */
export function withJobProgress<T extends AnalysisJob>(jobs: T[], progress: unknown): T[] {
  const next = progress as Partial<AnalysisJob> | null;
  let applied = false;
  const result = jobs.map(job => {
    if (!next || job.id !== next.id || job.state !== next.state || job.attempt !== next.attempt
      || !(next.completedUnits! >= job.completedUnits)) return job;
    applied = true;
    return { ...job, completedUnits: next.completedUnits!, totalUnits: next.totalUnits ?? null, executionProgress: next.executionProgress };
  });
  return applied ? result : jobs;
}

export function jobLabel(state: string): string {
  return ({ queued: "待機", running: "解析中", pausing: "停止処理中", paused: "一時停止", interrupted: "中断", succeeded: "完了", failed: "失敗", cancelled: "取消済み" } as Record<string, string>)[state] ?? state;
}
