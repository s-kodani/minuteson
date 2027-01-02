import { memo, useEffect } from "react";
import { meetingDiagnosticSummary, type MeetingDiagnostic } from "./meeting-diagnostics";
import { ToastNotice, toasts } from "./toast";
import { toastKey } from "./toast-state";

const type = "meeting-integrity";

/** 会議の診断を通知の履歴に残す。部品は、診断のある会議の分だけ作る。 */
export const MeetingIntegrityNotices = memo(function MeetingIntegrityNotices({ meetings, diagnostics }: {
  meetings: readonly { id: string; title: string }[]; diagnostics: ReadonlyMap<string | null, readonly MeetingDiagnostic[]>;
}) {
  return meetings.filter(meeting => diagnostics.has(meeting.id)).map(meeting =>
    <MeetingIntegrityNotice key={meeting.id} id={meeting.id} message={`会議「${meeting.title}」：${meetingDiagnosticSummary(diagnostics.get(meeting.id))!.label}。`} />);
});

function MeetingIntegrityNotice({ id, message }: { id: string; message: string }) {
  // 診断がなくなるとこの部品も消える。解決を知らせ、履歴から消した通知も、次に起きたときはもう一度残す。
  useEffect(() => () => toasts.resolve(toastKey(id, type)), [id]);
  return <ToastNotice scope={id} type={type} level="warning" historyOnly meetingId={id} message={message} />;
}
