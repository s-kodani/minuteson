import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CaptureMeeting } from "./capture-actions";
import { invoke, isTauri } from "./ipc.ts";
import { refreshMeetingTags } from "./meeting-tags-state.ts";

interface MeetingDiagnostic { meetingId: string | null; reason: string; message: string }
type ListStatus = "loading" | "ready" | "failed";
/** 画面やウィンドウに戻る操作が続いても、この間は読み直しを重ねない。 */
const REVALIDATE_INTERVAL_MS = 1000;

/** 読み直しても内容が同じなら前の値を返し、画面全体を描き直さない。 */
const keepSame = <T,>(next: T) => (previous: T): T => JSON.stringify(previous) === JSON.stringify(next) ? previous : next;

export function useMeetingList() {
  const [meetings, setMeetings] = useState<CaptureMeeting[]>([]);
  const [status, setStatus] = useState<ListStatus>(() => isTauri() ? "loading" : "ready");
  const [error, setError] = useState("");
  const [diagnostics, setDiagnostics] = useState<MeetingDiagnostic[]>([]);
  const [diagnosticError, setDiagnosticError] = useState("");
  const read = useRef(0);
  const reading = useRef(0);
  const readAt = useRef(Number.NEGATIVE_INFINITY);
  const stale = useRef(false);
  const refresh = useCallback(async (readRows = () => invoke<CaptureMeeting[]>("list_meetings")) => {
    if (!isTauri()) return;
    const epoch = ++read.current;
    stale.current = false;
    reading.current++;
    readAt.current = performance.now();
    void refreshMeetingTags();
    void invoke<{ items: MeetingDiagnostic[] }>("get_meeting_list_diagnostics").then(value => {
      if (!value || !Array.isArray(value.items) || value.items.some(item => !item || (item.meetingId !== null && typeof item.meetingId !== "string") || typeof item.reason !== "string" || !item.reason || typeof item.message !== "string" || !item.message)) throw Error("会議の診断を確認できません。");
      if (epoch === read.current) { setDiagnostics(keepSame(value.items)); setDiagnosticError(""); }
    }).catch(cause => { if (epoch === read.current) setDiagnosticError(String(cause)); });
    try {
      const rows = await readRows();
      if (!Array.isArray(rows)) throw Error("会議一覧の形式を確認できません。");
      if (epoch === read.current) { setMeetings(keepSame(rows)); setStatus("ready"); setError(""); }
    } catch (cause) {
      if (epoch === read.current) { setStatus("failed"); setError(String(cause)); }
    } finally {
      reading.current--;
    }
  }, []);
  /** 画面やウィンドウに戻ったときの読み直し。読み込み中や直後は重ねず、読み始めたら true。
   * 最初の読み取りは、起動時の呼び出し元が行う。保存の直後の読み直しは、必ず読む `refresh` を使う。 */
  const revalidate = useCallback(() => {
    if (!isTauri() || read.current === 0 || reading.current > 0 || performance.now() - readAt.current < REVALIDATE_INTERVAL_MS) return false;
    void refresh();
    return true;
  }, [refresh]);
  /** 一覧を表示していない間に中身が変わった印を付ける。`refreshIfStale` が1回だけ読み直す。 */
  const markStale = useCallback(() => { stale.current = true; }, []);
  const refreshIfStale = useCallback(() => { if (stale.current) void refresh(); }, [refresh]);
  /** まとめての処理で終わった会議を、読み直さずに手元の一覧へ反映する。読み取り中の古い一覧では戻さない。
   * 呼び出し元は、処理の最後に必ず `refresh` で読み直す。 */
  const applyLocally = useCallback((change: (rows: CaptureMeeting[]) => CaptureMeeting[]) => { ++read.current; setMeetings(change); }, []);
  useEffect(() => () => { ++read.current; }, []);
  const byMeeting = useMemo(() => {
    const grouped = new Map<string | null, MeetingDiagnostic[]>();
    for (const item of diagnostics) {
      const items = grouped.get(item.meetingId) ?? [];
      if (!items.some(other => other.message === item.message && other.reason === item.reason)) items.push(item);
      grouped.set(item.meetingId, items);
    }
    return grouped;
  }, [diagnostics]);
  return { meetings, status, error, byMeeting, diagnosticError, refresh, revalidate, markStale, refreshIfStale, applyLocally };
}
