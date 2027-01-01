import type { JobState } from "./generated/contracts";

/** 処理（ジョブ）の状態の表。状態の一覧、判定、表示名はここから作る。
 *  状態が増えると、ここに足すまで型検査が失敗する。
 *  active：終わっていない。pausable：一時停止できる。stopped：一時停止か中断で、再開できる。
 *  executing：処理が動いている。attention：利用者の確認が必要。 */
const jobStates = {
  queued: { label: "待機", active: true, pausable: true, stopped: false, executing: false, attention: false },
  running: { label: "解析中", active: true, pausable: true, stopped: false, executing: true, attention: false },
  pausing: { label: "停止処理中", active: true, pausable: false, stopped: false, executing: true, attention: false },
  paused: { label: "一時停止", active: true, pausable: false, stopped: true, executing: false, attention: false },
  interrupted: { label: "中断", active: true, pausable: false, stopped: true, executing: false, attention: true },
  succeeded: { label: "完了", active: false, pausable: false, stopped: false, executing: false, attention: false },
  failed: { label: "失敗", active: false, pausable: false, stopped: false, executing: false, attention: true },
  cancelled: { label: "取消済み", active: false, pausable: false, stopped: false, executing: false, attention: false },
} satisfies Record<JobState, { label: string; active: boolean; pausable: boolean; stopped: boolean; executing: boolean; attention: boolean }>;

export type ActiveJobState = { [State in JobState]: (typeof jobStates)[State]["active"] extends true ? State : never }[JobState];
export const allJobStates = Object.keys(jobStates) as JobState[];
export const isJobState = (state: string): state is JobState => Object.hasOwn(jobStates, state);
export const jobStateLabel = (state: JobState) => jobStates[state].label;
export const isActiveJobState = (state: string): state is ActiveJobState => isJobState(state) && jobStates[state].active;
export const canPauseJob = (state: string) => isJobState(state) && jobStates[state].pausable;
export const isStoppedJobState = (state: string) => isJobState(state) && jobStates[state].stopped;
export const isExecutingJobState = (state: string) => isJobState(state) && jobStates[state].executing;
export const jobNeedsAttention = (state: string) => isJobState(state) && jobStates[state].attention;
