/** 会議一覧の「時間」列の表記。1時間未満は `23:45`、1時間以上は `1:23:45`。秒未満は切り捨てる。 */
export interface MeetingDurationText { visible: string; spoken: string }

const NONE: MeetingDurationText = { visible: "—", spoken: "音声の長さなし" };

export function formatMeetingDuration(durationUs: number | null | undefined): MeetingDurationText {
  if (durationUs == null || !Number.isSafeInteger(durationUs) || durationUs < 0) return NONE;
  const total = Math.floor(durationUs / 1_000_000);
  const hours = Math.floor(total / 3600), minutes = Math.floor(total / 60) % 60, seconds = total % 60;
  const two = (value: number) => String(value).padStart(2, "0");
  return {
    visible: hours > 0 ? `${hours}:${two(minutes)}:${two(seconds)}` : `${minutes}:${two(seconds)}`,
    spoken: `${hours > 0 ? `${hours}時間` : ""}${hours > 0 || minutes > 0 ? `${minutes}分` : ""}${seconds}秒`,
  };
}
