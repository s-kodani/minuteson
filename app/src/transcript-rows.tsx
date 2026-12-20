import { memo, type ReactNode, type RefObject } from "react";
import { IconButton } from "./action-icon";
import { SpeakerLabels } from "./speaker-label";
import { IdentificationBadge } from "./speaker-identification";
import { appShortcut, overlayOpen } from "./keyboard";
import { shouldOpenTranscriptBody, shouldOpenTranscriptBodyFromKey } from "./transcript-body-activation";
import { searchHighlights, type Speaker, type Utterance } from "./transcript-state";

export function timeLabel(microseconds: number): string {
  const seconds = Math.floor(microseconds / 1_000_000);
  return [Math.floor(seconds / 3600), Math.floor(seconds % 3600 / 60), seconds % 60].map(value => String(value).padStart(2, "0")).join(":");
}

// 検索語に当たる部分を <mark> で囲む。文字そのものは変えないので、選択とコピーは本文のまま。
function highlighted(text: string, term: string): ReactNode {
  const ranges = searchHighlights(text, term);
  if (!ranges.length) return text;
  const parts: ReactNode[] = [];
  let done = 0;
  for (const [start, end] of ranges) {
    parts.push(text.slice(done, start), <mark key={start}>{text.slice(start, end)}</mark>);
    done = end;
  }
  parts.push(text.slice(done));
  return parts;
}

// The editor owns the current lock, audio owner and draft. Memoized rows call
// these live handlers rather than capturing an old revision or playback token.
export interface TranscriptRowActions {
  play: (row: Utterance, toggle: boolean) => void;
  openText: (row: Utterance) => void;
  changeText: (id: string, text: string) => void;
  saveText: (id: string) => void;
  cancelText: (id: string) => void;
  assign: (row: Utterance, opener: HTMLElement) => void;
}
type SharedProps = {
  colorKeys?: Readonly<Record<string,string>>;
  /** 話者分離をしていない会議。手で話者を設定していない発言には、話者を表示しない。 */
  separated?: boolean;
  meetingId: string; speakers: readonly Speaker[]; canPlay: boolean; editable: boolean;
  saveFailed: boolean; dirty: boolean; actions: RefObject<TranscriptRowActions>;
  /** 本文で強調する検索語（searchTerm の形）。 */
  searchTerm: string;
};

const TranscriptRow = memo(function TranscriptRow({ utterance, text, playing, meetingId, speakers, colorKeys, separated = true, canPlay, editable, saveFailed, dirty, actions, searchTerm }: SharedProps & {
  utterance: Utterance; text: string | undefined; playing: boolean;
}) {
  const label = timeLabel(utterance.startUs);
  const content = text === undefined ? highlighted(utterance.effectiveText, searchTerm) : null;
  return <article data-utterance-id={utterance.id} className={`utterance-row${playing ? " utterance-playing" : ""}`}
    aria-current={playing ? "true" : undefined} tabIndex={0} aria-label={`${label}の発言行`} aria-keyshortcuts="Space"
    onKeyDown={event => {
      if (event.target !== event.currentTarget || !canPlay || appShortcut(event.nativeEvent) !== "playback" || overlayOpen()) return;
      event.preventDefault(); actions.current.play(utterance, true);
    }}>
    <div className="utterance-meta"><SpeakerLabels meetingId={meetingId} speakerIds={utterance.speakerIds} times={utterance.speakerTimes} speakers={speakers} colorKeys={colorKeys} hideUnknown={!separated} />
      <button type="button" className="utterance-stamp" aria-label="音声を再生" title={label + "–" + timeLabel(utterance.endUs)}
        disabled={!canPlay} onClick={() => actions.current.play(utterance, false)}><time>{label}</time></button></div>
    <IdentificationBadge value={utterance.speakerIdentification}/>
    {text !== undefined ? <div className="utterance-text-edit">
      <textarea autoFocus aria-label={label + "の発言"} rows={2} maxLength={20000} value={text} readOnly={!editable}
        onChange={event => actions.current.changeText(utterance.id, event.target.value)} onKeyDown={event => {
          if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 || event.repeat) return;
          if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) { event.preventDefault(); actions.current.saveText(utterance.id); }
          if (event.key === "Escape") { event.preventDefault(); actions.current.cancelText(utterance.id); }
        }} />
      <div className="transcript-actions"><button type="button" disabled={!editable || saveFailed} onClick={() => actions.current.saveText(utterance.id)}>保存</button>
        <button type="button" className="small-secondary" disabled={saveFailed || dirty} onClick={() => actions.current.cancelText(utterance.id)}>キャンセル</button></div>
    </div> : <div className="utterance-text">{editable ? <span role="button" className="transcript-body-edit" aria-label={label + "の発言を編集"} tabIndex={0}
      onKeyDown={event => { if (shouldOpenTranscriptBodyFromKey(event.nativeEvent)) { event.preventDefault(); actions.current.openText(utterance); } }}
      onClick={event => { const body = event.currentTarget; if (shouldOpenTranscriptBody(event.detail, body.ownerDocument.getSelection(), node => body.contains(node))) actions.current.openText(utterance); }}>{content}</span> : <span>{content}</span>}</div>}
    <div className="utterance-edit-tools options-modal">
      <IconButton className="options-modal-trigger" label={label + (separated || utterance.speakerIds.length ? "の話者を変更" : "の話者を設定")} icon="more" aria-haspopup="dialog" disabled={!editable || saveFailed}
        onClick={event => actions.current.assign(utterance, event.currentTarget)} />
    </div>
  </article>;
});

export interface TranscriptRowPlacement { index: number; top: number }

// 表示と一時的な操作制限は外側で管理し、各行はタブ切替や再生位置の更新時も再利用する。
export const TranscriptRows = memo(function TranscriptRows({ rows, texts, playingIds, placements, ...shared }: SharedProps & {
  rows: readonly Utterance[]; texts: Readonly<Record<string, string>>; playingIds: ReadonlySet<string>;
  placements?: readonly TranscriptRowPlacement[];
}) {
  const renderRow = (utterance: Utterance, index: number, top?: number) =>
    <div key={utterance.id} role="listitem" aria-setsize={rows.length} aria-posinset={index + 1}
      style={top === undefined ? undefined : { position: "absolute", insetInline: 0, top }}>
      <TranscriptRow {...shared} utterance={utterance}
        text={Object.hasOwn(texts, utterance.id) ? texts[utterance.id] : undefined} playing={playingIds.has(utterance.id)} />
    </div>;
  return placements ? placements.map(({ index, top }) => renderRow(rows[index], index, top))
    : rows.map((utterance, index) => renderRow(utterance, index));
});
