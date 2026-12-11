import { useEffect, useId, useState, type ReactNode } from "react";
import { InfoPopover } from "./info-popover";

// 会議全体の話者数を選ぶ部品。値の意味は「最大◯人」。null は自動。
// 1〜10人はタイル、11人からモデルが対応する上限までは数字の入力欄で指定する。
export const SPEAKER_TILE_MAX = 10;
export const SPEAKER_INPUT_MIN = SPEAKER_TILE_MAX + 1;

/** 全角の数字などを半角にそろえる。IME のまま入力しても受け付けるため。 */
function normalize(text: string) { return text.normalize("NFKC").trim(); }

/** 入力欄の内容が使えないときの理由。空欄と有効な値は null。 */
export function speakerInputError(text: string, max: number): string | null {
  const t = normalize(text);
  if (t === "") return null;
  if (!/^\d+$/.test(t)) return "半角の数字だけで入力してください。";
  const n = Number(t);
  if (n <= SPEAKER_TILE_MAX) return `${SPEAKER_TILE_MAX}人以下は上のボタンから選んでください。ここには${SPEAKER_INPUT_MIN}〜${max}の数を入力します。`;
  if (n > max) return `入力できるのは${max}人までです。${SPEAKER_INPUT_MIN}〜${max}の数を入力してください。`;
  return null;
}

export function SpeakerCountSelect({ label, max, value, disabled, onChange, onInvalidChange, help }: {
  label: string; value: number | null; disabled?: boolean; onChange: (value: number | null) => void;
  /** 指定できる話者数の上限。モデルが対応する値を渡す。 */
  max: number;
  /** 入力欄が使えない値のとき true。呼び出し側は開始・取り込みなどのボタンを無効にする。 */
  onInvalidChange?: (invalid: boolean) => void; help?: ReactNode;
}) {
  const id = useId(), labelId = `${id}-label`, hintId = `${id}-hint`, errorId = `${id}-error`, inputId = `${id}-input`;
  const [text, setText] = useState(value !== null && value > SPEAKER_TILE_MAX ? String(value) : "");
  const error = speakerInputError(text, max);
  const inputActive = text !== "";
  // 外から値が変わったとき（新しい画面は自動から始まる）、入力欄を値に合わせる。
  useEffect(() => {
    if (value === null || value <= SPEAKER_TILE_MAX) setText(current => current !== "" && speakerInputError(current, max) === null ? "" : current);
    else setText(current => normalize(current) === String(value) ? current : String(value));
  }, [value, max]);
  useEffect(() => { onInvalidChange?.(error !== null); }, [error, onInvalidChange]);
  useEffect(() => () => onInvalidChange?.(false), [onInvalidChange]);
  const pickTile = (n: number | null) => { setText(""); onInvalidChange?.(false); onChange(n); };
  const edit = (next: string) => {
    setText(next);
    onInvalidChange?.(speakerInputError(next, max) !== null); // 同じ描画で呼び出し側のボタンも無効にする
    const t = normalize(next);
    if (t === "") onChange(null); // 空にしたら自動に戻す
    else if (speakerInputError(next, max) === null) onChange(Number(t));
  };
  const tiles: (number | null)[] = [null, ...Array.from({ length: Math.min(SPEAKER_TILE_MAX, max) }, (_, i) => i + 1)];
  const summary = error ? "" : `話者数: ${inputActive ? `最大${normalize(text)}人` : value === null ? "自動" : `最大${value}人`}`;
  return <div className="info-field speaker-count-picker" role="group" aria-labelledby={labelId}>
    <div className="heading-with-info"><span id={labelId} className="speaker-count-label">{label}</span>{help && <InfoPopover label={label}>{help}</InfoPopover>}</div>
    <div className="speaker-count-tiles" role="radiogroup" aria-labelledby={labelId} aria-describedby={hintId}>
      {tiles.map(n => <label key={n ?? "auto"} className="speaker-count-tile" data-auto={n === null ? "" : undefined}>
        <input type="radio" name={`${id}-tiles`} disabled={disabled} checked={!inputActive && value === n} aria-label={n === null ? "自動" : `最大${n}人`} onChange={() => pickTile(n)} />
        <span aria-hidden="true">{n === null ? "自動" : n}</span>
      </label>)}
      {max >= SPEAKER_INPUT_MIN && <div className="speaker-count-number" data-active={inputActive && !error ? "" : undefined} data-invalid={error ? "" : undefined}>
        <label htmlFor={inputId}>{SPEAKER_INPUT_MIN}人以上の場合は入力</label>
        <span className="speaker-count-number-field">
          <input id={inputId} type="text" inputMode="numeric" autoComplete="off" spellCheck={false} disabled={disabled} value={text}
            placeholder={`${SPEAKER_INPUT_MIN}〜${max}`}
            aria-invalid={error ? true : undefined} aria-describedby={error ? `${hintId} ${errorId}` : hintId}
            onChange={event => edit(event.target.value)} />
          <span aria-hidden="true">人</span>
        </span>
      </div>}
    </div>
    {error && <p id={errorId} role="alert" className="speaker-count-error">{error}</p>}
    <p id={hintId} className="speaker-count-hint">選んだ人数は話者数の上限（最大◯人）です。実際の話者がそれより少なくてもかまいません。「自動」は人数を指定しません。</p>
    <p role="status" className="sr-only">{summary}</p>
  </div>;
}
