import { useSyncExternalStore } from "react";
import { invoke, isTauri } from "./ipc.ts";

/** 名前の決まり。保存の前の検査は Rust 側が正本で、ここは入力の案内に使う。 */
export const MAX_TAG_LENGTH = 20;

/** 大文字・小文字と全角・半角だけが違う名前は同じタグとして扱う（Rust 側の正規化と同じ NFKC → 小文字）。 */
export const tagKey = (name: string) => name.trim().normalize("NFKC").toLowerCase();
export const tagLength = (name: string) => [...name.trim()].length;

const collator = new Intl.Collator("ja", { sensitivity: "base" });
/** タグの表示順。日本語の辞書に近い順（ひらがなとカタカナは同じ音、英字は大文字・小文字を区別しない）。同じなら正規化した名前の文字コード順で決める。 */
export function compareTagNames(a: string, b: string): number {
  const result = collator.compare(a, b);
  if (result) return result;
  const [ka, kb] = [tagKey(a), tagKey(b)];
  return ka < kb ? -1 : ka > kb ? 1 : a < b ? -1 : a > b ? 1 : 0;
}

export interface TagCount { name: string; count: number }
export interface MeetingTagsSnapshot {
  /** 会議ごとの、付いているタグ（日本語の辞書に近い順）。 */
  byMeeting: Readonly<Record<string, readonly string[]>>;
  /** どれかの会議に付いているタグだけ。日本語の辞書に近い順。 */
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

/** Rust 側の並び（文字コード順）を、画面に出す日本語の辞書に近い順へ並べ直す。 */
export function sortSnapshot(value: MeetingTagsSnapshot): MeetingTagsSnapshot {
  return {
    byMeeting: Object.fromEntries(Object.entries(value.byMeeting).map(([id, names]) => [id, [...names].sort(compareTagNames)])),
    registry: [...value.registry].sort((a, b) => compareTagNames(a.name, b.name)),
  };
}

const empty: MeetingTagsSnapshot = { byMeeting: {}, registry: [] };
let snapshot = empty;
const listeners = new Set<() => void>();
let readEpoch = 0;

function publish(next: MeetingTagsSnapshot) {
  // 一覧を読み直すたびに呼ばれる。内容が同じなら画面へ知らせない。
  if (JSON.stringify(next) === JSON.stringify(snapshot)) return;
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
    if (epoch === readEpoch) publish(sortSnapshot(value));
  } catch { /* 前回のタグを表示し続ける。次の再読込で取り直す。 */ }
}

export type TagSave = { ok: true } | { ok: false; message: string };
/** 返る一覧はすべての会議の分なので、変更は1件ずつ送り、古い一覧で新しい一覧を上書きしない。 */
let changes: Promise<unknown> = Promise.resolve();
function change(command: "add_meeting_tag" | "remove_meeting_tag", meetingId: string, name: string): Promise<TagSave> {
  const sent = changes.then(() => send(command, meetingId, name));
  changes = sent;
  return sent;
}
async function send(command: "add_meeting_tag" | "remove_meeting_tag", meetingId: string, name: string): Promise<TagSave> {
  try {
    const value = await invoke<MeetingTagsSnapshot>(command, { meetingId, name });
    if (!valid(value)) throw Error("タグの形式を確認できません。");
    ++readEpoch;
    publish(sortSnapshot(value));
    return { ok: true };
  } catch (cause) { return { ok: false, message: messageOf(cause) }; }
}
export const addMeetingTag = (meetingId: string, name: string) => change("add_meeting_tag", meetingId, name);
export const removeMeetingTag = (meetingId: string, name: string) => change("remove_meeting_tag", meetingId, name);

export function useMeetingTags(): MeetingTagsSnapshot {
  return useSyncExternalStore(listener => { listeners.add(listener); return () => { listeners.delete(listener); }; }, () => snapshot);
}
