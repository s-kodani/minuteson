import { useLayoutEffect, useState } from "react";
import { ActionIcon } from "./action-icon";

/** 保存が完了した印を出しておく時間。 */
const SAVED_VISIBLE_MS = 3000;

/** 保存の状態。`text` は途中や未保存の状態で、あればそれを出す。
 * `savedEvent` が変わったとき（保存が完了したとき）だけ、「保存済み」を短い間だけ出す。
 * 読み込んだだけでは出さない。読み上げのため、中身がなくても枠は残す。 */
export function SaveStatus({ text, savedEvent }: { text: string; savedEvent: string | number }) {
  const [saved, setSaved] = useState(false);
  useLayoutEffect(() => {
    if (!savedEvent) return;
    setSaved(true);
    const timer = window.setTimeout(() => setSaved(false), SAVED_VISIBLE_MS);
    return () => window.clearTimeout(timer);
  }, [savedEvent]);
  // 保存の後に編集を始めたら、元の内容へ戻しても前の保存の印は出し直さない。
  useLayoutEffect(() => { if (text) setSaved(false); }, [text]);
  return <span className="save-status" role="status">{text || saved && <span className="save-status-saved"><ActionIcon name="check" />保存済み</span>}</span>;
}
