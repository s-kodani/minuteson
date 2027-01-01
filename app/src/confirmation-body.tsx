import { useState } from "react";
import { ErrorNotice } from "./toast";
import { confirmations } from "./confirmation-service";
import type { Confirmation } from "./confirmation-state";
import { SpeakerCountSelect } from "./speaker-count-select";
import { displayNativePathsInText } from "./native-path";

export function ConfirmationBody({ value }: { value: Confirmation<HTMLDialogElement, HTMLElement> }) {
  const [speakerInvalid, setSpeakerInvalid] = useState(false);
  const showFailure = value.phase === "failed" && !value.errorReported;
  return <div className="action-confirmation">
    <h2 id={`${value.id}-title`} tabIndex={-1}>{value.title}</h2>
    {value.target && <p className="confirmation-target">対象: {displayNativePathsInText(value.target)}</p>}
    {value.lead && <p className="confirmation-lead">{value.lead}</p>}
    {value.message && <p className="confirmation-impact">{displayNativePathsInText(value.message)}</p>}
    {value.details && <dl className="confirmation-details">{value.details.map(({ label, text }) => <div key={label}><dt>{label}</dt><dd>{text}</dd></div>)}</dl>}
    {value.notes && <ul className="confirmation-notes">{value.notes.map(note => <li key={note}>{note}</li>)}</ul>}
    {value.speakerCount !== undefined && value.speakerCountMax !== undefined && <div className="speaker-count-fields"><SpeakerCountSelect key={value.id} label="会議全体の話者数" max={value.speakerCountMax} value={value.speakerCount} disabled={value.phase !== "choosing"} onChange={count => confirmations.setSpeakerCount(value.id, count)} onInvalidChange={setSpeakerInvalid} /></div>}
    {value.phase === "running" && <p role="status">処理中です。完了応答を待っています。</p>}
    {value.phase === "running" && value.progressLabel && <><button type="button" disabled={!!value.progressPending || !!value.progressDone} onClick={() => void confirmations.runProgressAction(value.id)}>{value.progressLabel}</button>{value.progressDone && <p role="status">停止を要求しました。処理の終了応答を待っています。</p>}<ErrorNotice scope={`confirmation:${value.id}`} type="ConfirmationBody-progress" active={!!(value.progressError)}>停止要求を確認できませんでした。{value.progressError} 処理の終了を待つか、明示的に停止要求を再試行してください。</ErrorNotice></>}
    {value.inlineErrors ? showFailure && <p role="alert" className="confirmation-error">処理を完了できませんでした。{displayNativePathsInText(value.error ?? "")} 元の画面で状態を再確認してください。自動再実行はしません。</p> : <ErrorNotice scope={`confirmation:${value.id}`} type="ConfirmationBody-operation" active={showFailure}>処理を完了できませんでした。{value.error} 元の画面で状態を再確認してください。自動再実行はしません。</ErrorNotice>}
    <div className="confirmation-actions">
      {value.alternativeLabel && <button type="button" className="small-secondary" disabled={value.phase !== "choosing" || speakerInvalid} onClick={() => void confirmations.execute(value.id, true)}>{value.alternativeLabel}</button>}
      <button type="button" disabled={value.phase !== "choosing" || speakerInvalid} onClick={() => void confirmations.execute(value.id)}>{value.confirmLabel}</button>
    </div>
  </div>;
}
