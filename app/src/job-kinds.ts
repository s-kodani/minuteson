import type { JobKind } from "./generated/contracts";

/** 処理（ジョブ）の種類の表。種類の一覧と表示名はここから作る。
 *  種類が増えると、ここに足すまで型検査が失敗する。 */
const jobKinds = {
  transcription: { name: "文字起こし", voice: false, quiet: true, completion: "analysis" },
  diarization: { name: "話者分離", voice: false, quiet: true, completion: "analysis" },
  minutes_generation: { name: "議事録生成", voice: false, quiet: true, completion: "markdown" },
  voice_registration: { name: "声の登録", voice: true, quiet: false, completion: "voice" },
  voice_matching: { name: "声の照合", voice: true, quiet: false, completion: "voice" },
  speaker_completion: { name: "話者補完", voice: true, quiet: false, completion: "completion" },
} satisfies Record<JobKind, { name: string; voice: boolean; quiet: boolean; completion: "analysis" | "markdown" | "voice" | "completion" }>;

export const allJobKinds = Object.keys(jobKinds) as JobKind[];
/** 声の情報を使う処理。 */
export const voiceJobKinds = allJobKinds.filter(kind => jobKinds[kind].voice);
export const isJobKind = (kind: string): kind is JobKind => Object.hasOwn(jobKinds, kind);
export const jobName = (kind: JobKind) => jobKinds[kind].name;
/** 経過（受付・一時停止・再開・取り消し・開始）を通知しない処理。 */
export const quietJobKind = (kind: JobKind) => jobKinds[kind].quiet;
/** 成功した処理が残すもの。完了の記録の照合に使う。 */
export const jobCompletion = (kind: JobKind) => jobKinds[kind].completion;
