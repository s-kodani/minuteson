import { PLAYBACK_RATES, validateMissingRanges, type PlaybackInfo } from "./playback.ts";
import type { DraftUtteranceAudioRequest } from "./transcript-state.ts";

export type MeetingPlaybackMode = "mixed";
// Canonical meeting WAV and native playback use this rate on both platforms.
export const MEETING_SAMPLE_RATE = 16000;
export type MeetingPlaybackStartReference =
  | { kind: "utterance"; analysisId: string; utteranceId: string; expectedContentHash: string; startUs: number; endUs: number }
  | { kind: "draftUtterance"; request: DraftUtteranceAudioRequest }
  | { kind: "interval"; startUs: number; endUs: number; expectedDurationUs: number };
export type MeetingPlaybackRequest = { meetingId: string; mode: MeetingPlaybackMode; startReference?: MeetingPlaybackStartReference };
export type MeetingPlaybackRestore = { frame: number; rate: number; playing: boolean; endUs?: number };

export function meetingPlaybackStart(reference: MeetingPlaybackStartReference, durationUs: number): number {
  const start = reference.kind === "draftUtterance" ? reference.request.expectedStartUs : reference.startUs;
  const end = reference.kind === "draftUtterance" ? reference.request.expectedEndUs : reference.endUs;
  if (!Number.isSafeInteger(durationUs) || durationUs <= 0 || !Number.isSafeInteger(start) || !Number.isSafeInteger(end)
    || start < 0 || end <= start || end > durationUs
    || reference.kind === "interval" && reference.expectedDurationUs !== durationUs) throw Error("再生開始位置と会議音声の時間が一致しません。");
  return start;
}

/** The meeting holds finished saved audio. */
export function hasSavedAudio(lifecycle: string): boolean {
  return lifecycle === "recorded" || lifecycle === "imported";
}

// The shared player is also switched on for "archived", which salvage gives a
// meeting it rescued while still recording. Such a meeting has no saved audio
// (hasSavedAudio stays false), so nothing else treats it as having audio.
export function showsMeetingPlayer(lifecycle: string): boolean {
  return hasSavedAudio(lifecycle) || lifecycle === "archived";
}

export function meetingPlaybackModes(sourceType?: "recording" | "audio_import" | null): MeetingPlaybackMode[] {
  return sourceType ? ["mixed"] : [];
}

// Prefer both only when both saved sources actually exist. Never manufacture
// a missing PC track or change an explicitly selected mode after preparation.
export function preferredMeetingPlaybackMode(modes: readonly MeetingPlaybackMode[]): MeetingPlaybackMode | null {
  return modes.includes("mixed") ? "mixed" : null;
}

// This contract is distinct from a version-scoped utterance/evidence range.
// A mode change must not silently clamp the position into a changed recording.
export function validateMeetingPlayback(info: PlaybackInfo, mode: MeetingPlaybackMode, restore: MeetingPlaybackRestore): void {
  validateMissingRanges(info);
  if (!info.token || info.startUs !== 0 || !Number.isSafeInteger(info.endUs) || info.endUs <= 0
    || info.sampleRate !== MEETING_SAMPLE_RATE || info.channels !== 1 || info.trackKind !== mode
    || !Number.isSafeInteger(info.totalFrames) || info.totalFrames < 1
    || BigInt(info.totalFrames) !== (BigInt(info.endUs) * BigInt(MEETING_SAMPLE_RATE) + 999999n) / 1000000n
    || info.alignment !== "unverified") throw Error("会議全体の再生情報が保存音声と一致しません。");
  if (!Number.isSafeInteger(restore.frame) || restore.frame < 0 || restore.frame > info.totalFrames
    || !PLAYBACK_RATES.includes(restore.rate)
    || restore.endUs !== undefined && restore.endUs !== info.endUs) {
    throw Error("切替前の再生位置と会議音声が一致しません。最初から選び直してください。");
  }
}
