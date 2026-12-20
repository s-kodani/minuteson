export interface PlaybackTimeline {
  owner: string; session: string; meetingId: string; analysisId: string | null;
  utteranceId: string | null; scope: "meeting" | "utterance"; timeUs: number; playing: boolean; trackKind: string;
}
let current: PlaybackTimeline | null = null;
const listeners = new Set<()=>void>();
export const playbackTimeline = {
  snapshot:()=>current,
  subscribe:(listener:()=>void)=>{listeners.add(listener);return ()=>{listeners.delete(listener);};},
  publish:(value:PlaybackTimeline)=>{
    if(!Number.isSafeInteger(value.timeUs)||value.timeUs<0)return;
    if(current&&Object.entries(value).every(([key,v])=>current?.[key as keyof PlaybackTimeline]===v))return;
    current={...value};for(const listener of listeners)listener();
  },
  release:(owner:string)=>{if(current?.owner!==owner)return;current=null;for(const listener of listeners)listener();},
};

export interface FollowRow { id: string; sourceUtteranceId?: string; trackId?: string; startUs: number; endUs: number }
// この会議・解析・音声トラックの再生位置だけを扱う。当てはまれば対象の音声の種類を返す。
function selectedKinds(timeline: PlaybackTimeline | null, meetingId: string, analysisId: string | null): string[] | null {
  if(!timeline||timeline.meetingId!==meetingId||!Number.isSafeInteger(timeline.timeUs)||timeline.timeUs<0)return null;
  if(timeline.scope==="utterance"&&timeline.analysisId!==analysisId)return null;
  // Canonical meeting audio combines the saved sources on the meeting timeline.
  const selected = timeline.trackKind === "mixed" ? ["mic","system","imported","processed"]
    : timeline.trackKind === "both" ? ["mic","system"] : [timeline.trackKind];
  if(timeline.scope==="meeting"&&selected.some(kind=>!["mic","system","imported","processed"].includes(kind)))return null;
  return selected;
}

export function playingRows(rows: readonly FollowRow[], timeline: PlaybackTimeline | null, meetingId: string, analysisId: string | null, trackKinds: ReadonlyMap<string,string> | null = null): number[] {
  const selected=timeline?.playing?selectedKinds(timeline,meetingId,analysisId):null;
  if(!timeline||!selected)return [];
  const matches:number[]=[];
  rows.forEach((row,index)=>{
    if(!Number.isSafeInteger(row.startUs)||!Number.isSafeInteger(row.endUs)||row.startUs<0||row.endUs<=row.startUs
      ||row.startUs>timeline.timeUs||timeline.timeUs>=row.endUs)return;
    if(timeline.scope==="utterance" ? row.id===timeline.utteranceId||row.sourceUtteranceId===timeline.utteranceId
      : !!row.trackId&&!!trackKinds&&(trackKinds.get(row.trackId)==="processed" || selected.includes(trackKinds.get(row.trackId)??"")))matches.push(index);
  });
  return matches;
}

/** 「再生位置へ移動」の移動先。発言がなければ -1。一時停止中も最後の再生位置を使う。
 * 位置を含む発言がなければ直前の発言、最初の発言より前か位置がなければ最初の発言。 */
export function jumpTargetRow(rows: readonly FollowRow[], timeline: PlaybackTimeline | null, meetingId: string, analysisId: string | null, trackKinds: ReadonlyMap<string,string> | null = null): number {
  const current=playingRows(rows,timeline?{...timeline,playing:true}:null,meetingId,analysisId,trackKinds)[0];
  if(current!==undefined)return current;
  const position=timeline&&selectedKinds(timeline,meetingId,analysisId)?timeline.timeUs:null;
  let first=-1,previous=-1;
  rows.forEach((row,index)=>{
    if(first<0||row.startUs<rows[first].startUs)first=index;
    if(position!==null&&row.startUs<position&&(previous<0||row.startUs>=rows[previous].startUs))previous=index;
  });
  return previous<0?first:previous;
}
