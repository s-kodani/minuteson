import { dataRequest } from "./data-operation-state.ts";
import { audioDeletionSimplePublishRequest, audioDeletionSimpleReview } from "./audio-deletion-ui-state.ts";
import type { BulkSpec } from "./bulk-deletion.ts";
import { stopAllPlayback, stopMeetingPlayback } from "./playback-barrier.ts";

const unregistered = "登録されていないファイルがあります。1件ずつの削除で確かめてください。";
const unfinished = "前の削除が完了していません。設定画面で確認してください。";

/** 会議の削除。確認の画面を開く条件（新しい確認・実行できる・未登録のファイルがない）を、画面を開かずに判定する。 */
export const meetingBulkSpec: BulkSpec = {
  reviewCommand: "review_meeting_deletion",
  stopPlayback: stopMeetingPlayback,
  refusal(snapshot, id) {
    const p = snapshot.kind === "deletion" ? snapshot.deletionPreview : null;
    if (!p || p.meetingId !== id) return "削除の確認が見つかりません。";
    if (p.pending || p.phase !== "review") return unfinished;
    if (p.scopeMode !== "directory") return "この会議は1件ずつの削除で確かめてください。";
    if (!p.executeAllowed) return p.resumeReason ?? "いまは削除できません。";
    if (p.unregisteredCount > 0) return unregistered;
    return null;
  },
  request: snapshot => dataRequest(snapshot, "publish"),
  confirmationId: snapshot => snapshot.kind === "deletion" ? snapshot.deletionPreview?.confirmationId ?? null : null,
  completed: (snapshot, id) => snapshot.kind === "deletion" && snapshot.phase === "completed" && snapshot.deletionReceipt?.deleted === true && snapshot.deletionReceipt.meetingId === id,
  pendingRecord: snapshot => snapshot.kind === "deletion" && !!snapshot.deletionPreview?.pending,
};

/** 音声のみ削除。1件ずつの「2つのボタンの確認」と同じ新しい確認だけを扱い、登録されていない音声も1件ずつと同じく自動で対象に含める。 */
export const audioBulkSpec: BulkSpec = {
  reviewCommand: "review_meeting_audio_deletion",
  stopPlayback: () => stopAllPlayback(),
  refusal(snapshot, id) {
    const p = snapshot.kind === "audio_deletion" ? snapshot.audioDeletionPreview : null;
    if (!p || p.meetingId !== id) return "音声の削除の確認が見つかりません。";
    if (p.pending || !audioDeletionSimpleReview(p)) return unfinished;
    if (!p.executeAllowed) return p.resumeReason ?? "いまは音声を削除できません。";
    return null;
  },
  // 1件ずつの確認と同じ判断（登録されていない音声があれば delete_including_unregistered）を既存の関数で行う。
  request: snapshot => {
    const p = snapshot.kind === "audio_deletion" ? snapshot.audioDeletionPreview : null;
    if (!p) throw Error("音声削除の新しい確認を開いてください。");
    return audioDeletionSimplePublishRequest(snapshot, p.confirmationId);
  },
  confirmationId: snapshot => snapshot.kind === "audio_deletion" ? snapshot.audioDeletionPreview?.confirmationId ?? null : null,
  completed: (snapshot, id) => snapshot.kind === "audio_deletion" && snapshot.phase === "completed" && snapshot.audioDeletionReceipt?.audioDeleted === true && snapshot.audioDeletionReceipt.meetingId === id,
  pendingRecord: snapshot => snapshot.kind === "audio_deletion" && !!snapshot.audioDeletionPreview?.pending,
};
