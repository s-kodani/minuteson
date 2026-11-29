import type { AnalysisJob } from "./analysis-state.ts";
import type { MinutesRuntimeProgress } from "./generated/contracts.ts";
import { validateMinutesRuntimeProgress } from "./generated/validators.js";

const phases = ["verifying", "starting", "input", "generating", "saving"];
export interface MinutesRuntimeState {
  current?: MinutesRuntimeProgress;
  reached: number;
  stoppedAtMs: number;
  stoppedThrough: number;
}

export function observeMinutesRuntime(prior: MinutesRuntimeState | undefined, value: unknown): MinutesRuntimeState | undefined {
  const current = acceptMinutesRuntime(prior?.current, value);
  if (!current || current === prior?.current) return prior;
  const stoppedAtMs = prior?.stoppedAtMs ?? 0, stoppedThrough = prior?.stoppedThrough ?? 0;
  if (current.startedAtUtcMs < stoppedAtMs || current.invocationOrder <= stoppedThrough) return prior;
  const sameUnit = prior?.current?.jobId === current.jobId && prior.current.specHash === current.specHash
    && prior.current.attempt === current.attempt && prior.current.unitIndex === current.unitIndex;
  return { current, reached: Math.max(sameUnit ? prior.reached : 0, phases.indexOf(current.phase)), stoppedAtMs, stoppedThrough };
}

// 再開後も attempt は同じなので、停止した呼び出しの順序を保持する。
export function reconcileMinutesRuntime(prior: MinutesRuntimeState | undefined, job: AnalysisJob): MinutesRuntimeState | undefined {
  if (job.kind !== "minutes_generation") return undefined;
  if (job.state === "running") return prior;
  if (job.state === "succeeded" || job.state === "failed" || job.state === "cancelled") return undefined;
  const stoppedAtMs = Math.max(prior?.stoppedAtMs ?? 0, job.updatedAt ?? 0);
  const stoppedThrough = prior?.stoppedThrough ?? 0;
  const current = prior?.current;
  // 取得した待機・停止のスナップショットより後に始まった呼び出しは保持する。
  if (current && (current.startedAtUtcMs > stoppedAtMs || current.startedAtUtcMs === stoppedAtMs && job.state === "queued")) {
    return { current, reached: phases.indexOf(current.phase), stoppedAtMs, stoppedThrough };
  }
  return { reached: 0, stoppedAtMs, stoppedThrough: Math.max(stoppedThrough, current?.invocationOrder ?? 0) };
}

export function minutesRuntimeForJob(job: AnalysisJob, state: MinutesRuntimeState | undefined): MinutesRuntimeState | undefined {
  return matchesRunningUnit(job, state?.current) ? state : undefined;
}

export function acceptMinutesRuntime(prior: MinutesRuntimeProgress | undefined, v: unknown): MinutesRuntimeProgress | undefined {
  if (!validateMinutesRuntimeProgress(v) || !v.invocation) return prior;
  if (prior && prior.jobId === v.jobId && (v.attempt < prior.attempt || v.attempt === prior.attempt && prior.specHash !== v.specHash)) return prior;
  if (prior && prior.jobId === v.jobId && prior.attempt === v.attempt && prior.specHash === v.specHash) {
    if (v.unitIndex < prior.unitIndex || v.invocationOrder < prior.invocationOrder) return prior;
    if (v.invocation === prior.invocation && (v.invocationOrder !== prior.invocationOrder || v.sequence <= prior.sequence || v.elapsedMs < prior.elapsedMs || phases.indexOf(v.phase) < phases.indexOf(prior.phase))) return prior;
    if (v.invocation === prior.invocation && v.outputBytes != null && v.outputBytes < (prior.outputBytes ?? 0)) return prior;
    if (v.invocation !== prior.invocation && v.invocationOrder === prior.invocationOrder) return prior;
  }
  return { ...v };
}
function matchesRunningUnit(job: AnalysisJob, runtime: MinutesRuntimeProgress | undefined): runtime is MinutesRuntimeProgress {
  return !!runtime && job.kind === "minutes_generation" && job.state === "running" && runtime.jobId === job.id
    && runtime.specHash === job.specHash && runtime.attempt === job.attempt && runtime.unitIndex === job.completedUnits
    && job.totalUnits !== null && runtime.unitIndex < job.totalUnits;
}

export function minutesRuntimeDetail(job: AnalysisJob, runtime: MinutesRuntimeProgress | undefined): string | undefined {
  if (!matchesRunningUnit(job, runtime)) return undefined;
  const phase = ({ verifying: "モデルと入力を確認中", starting: "エンジンを起動中", input: "入力を解析中", generating: runtime.merge ? "下書きを統合中" : "本文を生成中", saving: "結果を確認・保存中" })[runtime.phase];
  const backend = runtime.backend === "metal" || runtime.backend === "vulkan" ? "GPU · " : runtime.backend === "cpu" ? "CPU · " : "";
  const output = runtime.phase === "generating" && runtime.outputBytes != null ? ` · 出力量 ${outputSize(runtime.outputBytes)}` : "";
  return `${runtime.unitIndex + 1}工程目：${backend}${phase}${output}`;
}

function outputSize(bytes: number): string {
  const [divisor, unit] = bytes >= 1_000_000 ? [1_000_000, "MB"] : bytes >= 1_000 ? [1_000, "KB"] : [1, "B"];
  return `${(bytes / divisor).toLocaleString("ja-JP", { maximumFractionDigits: 1 })} ${unit}`;
}
