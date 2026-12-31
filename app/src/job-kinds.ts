import type { JobKind } from "./generated/contracts";

/** 処理（ジョブ）の種類の表。種類の一覧と表示名はここから作る。
 *  種類が増えると、ここに足すまで型検査が失敗する。 */
const jobKinds = {
  transcription: { name: "文字起こし", voice: false },
  diarization: { name: "話者分離", voice: false },
  minutes_generation: { name: "議事録生成", voice: false },
  voice_registration: { name: "声の登録", voice: true },
  voice_matching: { name: "声の照合", voice: true },
  speaker_completion: { name: "話者補完", voice: true },
} satisfies Record<JobKind, { name: string; voice: boolean }>;

export const allJobKinds = Object.keys(jobKinds) as JobKind[];
/** 声の情報を使う処理。 */
export const voiceJobKinds = allJobKinds.filter(kind => jobKinds[kind].voice);
export const isJobKind = (kind: string): kind is JobKind => Object.hasOwn(jobKinds, kind);
export const jobName = (kind: JobKind) => jobKinds[kind].name;
