import { useSyncExternalStore } from "react";
import { invoke, isTauri } from "./ipc.ts";

/** 名前の決まり。保存の前の検査は Rust 側が正本で、ここは入力の案内に使う。 */
export const MAX_TAG_LENGTH = 20;

/** 大文字・小文字と全角・半角だけが違う名前は同じタグとして扱う（Rust 側の正規化と同じ NFKC → 小文字）。 */
export const tagKey = (name: string) => name.trim().normalize("NFKC").toLowerCase();
export const tagLength = (name: string) => [...name.trim()].length;

export interface TagCount { name: string; count: number }
export interface MeetingTagsSnapshot {
  /** 会議ごとの、付いているタグ（名前順）。 */
  byMeeting: Readonly<Record<string, readonly string[]>>;
  /** どれかの会議に付いているタグだけ。名前順。 */
  registry: readonly TagCount[];
}

export type TagNameCheck =
  | { ok: true; name: string; existing: boolean }
  | { ok: false; message: string };

/** 入力した名前を案内のために確かめる。既存のタグと同じとみなせるときは、既存の綴りを返す。 */
export function checkTagName(raw: string, registry: readonly TagCount[], attached: readonly string[]): TagNameCheck {
  const name = raw.trim();
  if (!name) return { ok: false, message: "タグ名を入力してください。" };
  if (tagLength(name) > MAX_TAG_LENGTH) return { ok: false, message: `タグ名は${MAX_TAG_LENGTH}文字以内で入力してください。` };
  const key = tagKey(name);
  const known = registry.find(tag => tagKey(tag.name) === key);
  const shown = known?.name ?? name;
  if (attached.some(item => tagKey(item) === key)) return { ok: false, message: `「${shown}」はすでに付いています。` };
  return { ok: true, name: shown, existing: !!known };
}

const empty: MeetingTagsSnapshot = { byMeeting: {}, registry: [] };
let snapshot = empty;
const listeners = new Set<() => void>();
let readEpoch = 0;

function publish(next: MeetingTagsSnapshot) {
  snapshot = next;
  for (const listener of listeners) listener();
}
function valid(value: unknown): value is MeetingTagsSnapshot {
  const item = value as Partial<MeetingTagsSnapshot> | null;
  return !!item && typeof item === "object" && !!item.byMeeting && typeof item.byMeeting === "object"
    && Array.isArray(item.registry) && item.registry.every(tag => typeof tag?.name === "string" && Number.isInteger(tag?.count));
}
const messageOf = (cause: unknown) => cause instanceof Error ? cause.message : String(cause);

/** 会議一覧を読み直すときに一緒に呼ぶ。失敗しても前回のタグを残し、会議の一覧は妨げない。 */
export async function refreshMeetingTags(): Promise<void> {
  if (!isTauri()) return;
  const epoch = ++readEpoch;
  try {
    const value = await invoke<MeetingTagsSnapshot>("list_meeting_tags");
    if (!valid(value)) throw Error("タグの形式を確認できません。");
    if (epoch === readEpoch) publish(value);
  } catch { /* 前回のタグを表示し続ける。次の再読込で取り直す。 */ }
}

export type TagSave = { ok: true } | { ok: false; message: string };
async function change(command: "add_meeting_tag" | "remove_meeting_tag", meetingId: string, name: string): Promise<TagSave> {
  try {
    const value = await invoke<MeetingTagsSnapshot>(command, { meetingId, name });
    if (!valid(value)) throw Error("タグの形式を確認できません。");
    ++readEpoch;
    publish(value);
    return { ok: true };
  } catch (cause) { return { ok: false, message: messageOf(cause) }; }
}
export const addMeetingTag = (meetingId: string, name: string) => change("add_meeting_tag", meetingId, name);
export const removeMeetingTag = (meetingId: string, name: string) => change("remove_meeting_tag", meetingId, name);

export function useMeetingTags(): MeetingTagsSnapshot {
  return useSyncExternalStore(listener => { listeners.add(listener); return () => { listeners.delete(listener); }; }, () => snapshot);
}
