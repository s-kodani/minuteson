import { useAppName } from "./window-environment";
import { stageLabel, type StageProgress } from "./stage-progress";

export function StartupLoading({ recordingRecovery, moveCleanup }: { recordingRecovery?: StageProgress; moveCleanup?: StageProgress }) {
  const appName = useAppName();
  const progress = moveCleanup ?? recordingRecovery;
  const recoveryLabel = moveCleanup ? "移動後のコピー元を削除しています…" : recordingRecovery?.stage === "preparing" ? "録音を復旧しています…" : stageLabel(recordingRecovery);
  const total = progress?.total ?? 0;
  const percent = progress && total > 0 ? Math.floor(progress.completed / total * 100) : undefined;
  return <main className="startup-loading" aria-label="起動確認">
    <div className="startup-loading-group">
      <p role="status">{recoveryLabel ?? `${appName}を起動しています…`}</p>
      <div className="startup-loading-progress" role="progressbar" aria-label={recoveryLabel ?? "起動処理中"} aria-valuenow={percent}>
        <span aria-hidden="true" style={percent === undefined ? undefined : { width: `${percent}%` }} />
      </div>
      {percent !== undefined && <span aria-hidden="true">{percent}%</span>}
    </div>
  </main>;
}
