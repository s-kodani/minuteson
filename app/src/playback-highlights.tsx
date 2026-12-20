import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react";
import { playingRows, playbackTimeline, type FollowRow } from "./playback-follow";

// 発言一覧が再生に自動で追従するか。手で一覧を動かすと false にし、次に再生を始めたときに戻す。
export function useFollowSwitch(meetingId: string) {
  const following = useRef(true);
  useEffect(() => {
    const playing = () => { const value = playbackTimeline.snapshot(); return !!value?.playing && value.meetingId === meetingId; };
    let wasPlaying = playing();
    return playbackTimeline.subscribe(() => {
      const next = playing();
      if (next && !wasPlaying) following.current = true;
      wasPlaying = next;
    });
  }, [meetingId]);
  return following;
}

// Emphasis only. Following the emphasized rows belongs to the scroll region.
export function usePlaybackHighlights({ meetingId, analysisId, rows, active, trackKinds }: {
  meetingId: string; analysisId: string | null; rows: readonly FollowRow[];
  active: boolean; trackKinds: ReadonlyMap<string, string> | null;
}) {
  // Select identities, not clock ticks. A stable snapshot and Set let memoized
  // lists skip reconciliation until the highlighted rows actually change.
  const snapshot = useCallback(() => JSON.stringify((active
    ? playingRows(rows, playbackTimeline.snapshot(), meetingId, analysisId, trackKinds) : [])
    .map(index => rows[index].id)), [active, rows, meetingId, analysisId, trackKinds]);
  const ids = useSyncExternalStore(playbackTimeline.subscribe, snapshot);
  return useMemo(() => new Set<string>(JSON.parse(ids)), [ids]);
}
