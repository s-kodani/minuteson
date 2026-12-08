import { useId, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { ActionIcon } from "./action-icon";
import { CommonModal } from "./common-modal";
import { MAX_TAG_LENGTH, addMeetingTag, checkTagName, removeMeetingTag, tagKey, type TagCount } from "./meeting-tags-state";
import "./meeting-tags.css";

/** 一覧の会議名の下に並べる、読み取り専用のタグ。タグがなくても行の高さをそろえる。 */
export function TagList({ names }: { names: readonly string[] }) {
  if (!names.length) return <div className="tag-list-space" aria-hidden="true" />;
  return <ul className="tag-list" aria-label="タグ">{names.map(name => <li key={name} className="tag-chip">{name}</li>)}</ul>;
}

/** 外せるタグ。「×」の名前にタグ名を含め、読み上げだけで外すタグが分かるようにする。 */
function RemovableTags({ names, locked, label = "付いているタグ", owner = "", onRemove }: {
  names: readonly string[]; locked: boolean; label?: string; owner?: string; onRemove: (name: string, byKeyboard: boolean) => void;
}) {
  return <ul className="tag-list" aria-label={label}>{names.map(name => <li key={name} className="tag-chip tag-chip-removable">
    <span>{name}</span>
    <button type="button" className="tag-remove" aria-label={`${owner}タグ「${name}」を外す`} title={`「${name}」を外す`} disabled={locked} onClick={event => onRemove(name, event.detail === 0)}><ActionIcon name="close" /></button>
  </li>)}</ul>;
}

interface PickerProps {
  meetingId: string;
  attached: readonly string[];
  registry: readonly TagCount[];
  locked: boolean;
  /** 付いているタグを、この中にも並べる（一覧の編集画面）。詳細では見出しの横にあるので出さない。 */
  showAttached?: boolean;
  inputRef?: RefObject<HTMLInputElement | null>;
}

/** 既存のタグから選ぶ、または新しい名前を入力して付ける。付け外しはその場で保存する。 */
function TagPicker({ meetingId, attached, registry, locked, showAttached = false, inputRef }: PickerProps) {
  const id = useId();
  const [text, setText] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const typed = text.trim(), count = [...typed].length, over = count > MAX_TAG_LENGTH;
  const check = typed ? checkTagName(text, registry, attached) : null;
  const message = error || (over && check && !check.ok ? check.message : "");
  const key = tagKey(typed);
  const choices = registry.filter(tag => !attached.some(item => tagKey(item) === tagKey(tag.name)) && (!key || tagKey(tag.name).includes(key)));

  const attach = async (name: string) => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    const result = await addMeetingTag(meetingId, name);
    setBusy(false);
    if (result.ok) { setText(""); setNotice(`タグ「${name}」を付けました。`); }
    else setError(result.message);
  };
  const submit = (event: { preventDefault: () => void }) => {
    event.preventDefault();
    const result = checkTagName(text, registry, attached);
    if (!result.ok) { setError(result.message); setNotice(""); return; }
    void attach(result.name);
  };
  const detach = async (name: string) => {
    setError(""); setNotice("");
    const result = await removeMeetingTag(meetingId, name);
    if (result.ok) setNotice(`タグ「${name}」を外しました。`); else setError(result.message);
  };

  return <div className="tag-picker">
    {showAttached && <section className="tag-picker-section">
      <h3>付いているタグ</h3>
      {attached.length ? <RemovableTags names={attached} locked={locked || busy} onRemove={name => void detach(name)} /> : <p className="tag-empty">タグは付いていません。</p>}
    </section>}
    <form className="tag-picker-section" onSubmit={submit} noValidate>
      <label htmlFor={`${id}-name`}>名前を入力して付ける</label>
      <div className="tag-input-row">
        <input ref={inputRef} id={`${id}-name`} type="text" value={text} autoComplete="off" disabled={locked} placeholder="例：定例、プロジェクトA"
          aria-invalid={!!message} aria-describedby={`${id}-help`}
          onChange={event => { setText(event.target.value); setError(""); setNotice(""); }} />
        <button type="submit" disabled={locked || busy || !typed}>付ける</button>
      </div>
      <p id={`${id}-help`} className="tag-help">
        <span className={over ? "tag-count tag-count-over" : "tag-count"} aria-hidden="true">{count}/{MAX_TAG_LENGTH}</span>
        <span className="tag-help-text">
          {check?.ok ? check.existing ? `既存のタグ「${check.name}」を付けます。` : `新しいタグ「${check.name}」を登録して付けます。` : `1〜${MAX_TAG_LENGTH}文字。大文字・小文字や全角・半角の違いは同じタグとして扱います。`}
        </span>
      </p>
      <p className="tag-error" role="alert">{message}</p>
    </form>
    <section className="tag-picker-section">
      <h3 id={`${id}-choices`}>既存のタグから選ぶ</h3>
      {choices.length
        ? <ul className="tag-choices" aria-labelledby={`${id}-choices`}>{choices.map(tag => <li key={tag.name}>
          <button type="button" className="tag-choice" disabled={locked || busy} onClick={() => void attach(tag.name)}><ActionIcon name="plus" />{tag.name}</button>
        </li>)}</ul>
        : <p className="tag-empty">{registry.length && !key ? "選べる既存のタグはありません。" : key ? "入力に合う既存のタグはありません。" : "既存のタグはありません。"}</p>}
    </section>
    <p className="sr-only" role="status">{notice}</p>
  </div>;
}

interface InlineProps {
  meetingId: string;
  attached: readonly string[];
  registry: readonly TagCount[];
  locked: boolean;
  /** 会議一覧の行で使うとき。読み上げの名前に会議名を含め、外した結果は一覧へ知らせる。 */
  row?: { title: string; removing: () => void; removed: (name: string) => void };
}

/** 会議詳細（作成日時の右）と会議一覧の行（会議名の下）で、付いているタグ・「×」・「＋」を並べる。 */
export function MeetingTagsInline({ meetingId, attached, registry, locked, row }: InlineProps) {
  const [open, setOpen] = useState(false);
  const [failure, setFailure] = useState("");
  const addLabel = row ? `「${row.title}」にタグを追加` : "タグを追加";
  const trigger = useRef<HTMLButtonElement>(null), popup = useRef<HTMLDivElement>(null), input = useRef<HTMLInputElement>(null);

  useLayoutEffect(() => {
    const menu = popup.current, button = trigger.current;
    if (!open || !menu || !button) return;
    const close = (restore: boolean) => { setOpen(false); if (restore) button.focus({ preventScroll: true }); };
    // 一覧の行では、下に収まらなければ上に開く。向きは開いたときに決め、入力中に反対側へ飛ばさない。
    // 上に開くときは行の上端を基準にして、編集中の行（会議名とタグ）を隠さない。行の上に収まらなければ「＋」の上に置く。
    const meetingRow = row ? button.closest("tr") : null;
    let above: boolean | undefined;
    const place = () => {
      const rect = button.getBoundingClientRect(), width = Math.min(340, innerWidth - 16);
      menu.style.width = `${width}px`;
      menu.style.maxHeight = `${Math.max(120, innerHeight - 16)}px`;
      const bounds = menu.getBoundingClientRect();
      menu.style.left = `${Math.max(8, Math.min(rect.left, innerWidth - width - 8))}px`;
      above ??= !!row && rect.bottom + 6 + bounds.height > innerHeight - 8;
      const rowTop = meetingRow?.getBoundingClientRect().top ?? rect.top;
      const over = (rowTop - bounds.height - 6 >= 8 ? rowTop : rect.top) - bounds.height - 6;
      menu.style.top = `${Math.max(8, above ? over : Math.min(rect.bottom + 6, innerHeight - bounds.height - 8))}px`;
    };
    menu.showPopover(); place(); input.current?.focus({ preventScroll: true });
    const key = (event: KeyboardEvent) => { if (event.key === "Escape" && !event.isComposing) { event.preventDefault(); event.stopImmediatePropagation(); close(true); } };
    const outside = (event: Event) => {
      // WebKit は中のボタンを押すと、周りのフォーカスできる領域（会議一覧の表など）へフォーカスを移す。
      // 入力欄を含む領域への移動では閉じず、クリックを届かせる。外を押したときは pointerdown で閉じる。
      if (event.type === "focusin" && event.target instanceof Node && event.target.contains(menu)) return;
      if (!event.composedPath().includes(menu) && !event.composedPath().includes(button)) close(false);
    };
    const resize = new ResizeObserver(place); resize.observe(menu);
    if (row && button.parentElement) resize.observe(button.parentElement);
    if (row) document.addEventListener("scroll", place, true);
    document.addEventListener("keydown", key, true); document.addEventListener("pointerdown", outside, true); document.addEventListener("focusin", outside);
    window.addEventListener("resize", place);
    return () => {
      resize.disconnect();
      document.removeEventListener("scroll", place, true);
      document.removeEventListener("keydown", key, true); document.removeEventListener("pointerdown", outside, true); document.removeEventListener("focusin", outside);
      window.removeEventListener("resize", place);
      if (menu.matches(":popover-open")) menu.hidePopover();
    };
  }, [open]);

  const remove = async (name: string, byKeyboard: boolean) => {
    setFailure(""); row?.removing();
    const result = await removeMeetingTag(meetingId, name);
    if (!result.ok) { setFailure(result.message); return; }
    if (!row) return;
    row.removed(name);
    // 押した「×」は消えるので、キーボードの操作では同じ行の「＋」へ移す。行ごと消えるときは一覧が移す。
    if (byKeyboard) setTimeout(() => { if (document.activeElement === document.body) trigger.current?.focus({ preventScroll: true }); });
  };
  const popupId = useId();
  return <div className={row ? "meeting-tags-inline meeting-tags-row" : "meeting-tags-inline"}>
    {attached.length
      ? <RemovableTags names={attached} locked={locked} label={row && "タグ"} owner={row && `「${row.title}」の`} onRemove={(name, byKeyboard) => void remove(name, byKeyboard)} />
      : !row && <span className="tag-none">タグなし</span>}
    <button ref={trigger} type="button" className="tag-add-button" aria-label={addLabel} title="タグを追加" aria-haspopup="dialog" aria-expanded={open} aria-controls={popupId}
      disabled={locked} onClick={() => { if (row) setFailure(""); setOpen(value => !value); }}><ActionIcon name="plus" /></button>
    {failure && <span className="tag-inline-error" role="alert">{failure}</span>}
    <div ref={popup} id={popupId} popover="manual" role="dialog" aria-label={addLabel} className="tag-popover" tabIndex={-1}>
      {open && <>
        <TagPicker meetingId={meetingId} attached={attached} registry={registry} locked={locked} inputRef={input} />
        <div className="tag-popover-actions"><button type="button" className="secondary" onClick={() => { setOpen(false); trigger.current?.focus({ preventScroll: true }); }}>閉じる</button></div>
      </>}
    </div>
  </div>;
}

interface DialogProps {
  meeting: { id: string; title: string } | null;
  attached: readonly string[];
  registry: readonly TagCount[];
  locked: boolean;
  restoreTarget: () => HTMLElement | null;
  onDismiss: () => void;
}

/** 会議一覧：行の操作メニューの「タグを編集」から開く画面。 */
export function MeetingTagsDialog({ meeting, attached, registry, locked, restoreTarget, onDismiss }: DialogProps) {
  const input = useRef<HTMLInputElement>(null);
  const meetingId = meeting?.id;
  // 開いた直後は入力欄に移し、キーボードですぐ名前を打てるようにする。
  useLayoutEffect(() => { if (meetingId) input.current?.focus({ preventScroll: true }); }, [meetingId]);
  return <CommonModal open={!!meeting} portal onDismiss={onDismiss} restoreTarget={restoreTarget} className="meeting-tags-dialog"
    aria-labelledby="meeting-tags-title" dismissLabel="閉じる">
    <h2 id="meeting-tags-title">タグを編集</h2>
    {meeting && <>
      <p className="meeting-tags-target">{meeting.title}</p>
      <TagPicker meetingId={meeting.id} attached={attached} registry={registry} locked={locked} showAttached inputRef={input} />
    </>}
  </CommonModal>;
}

interface FilterProps {
  tags: readonly TagCount[];
  selected: readonly string[];
  shown: number;
  locked: boolean;
  onToggle: (name: string) => void;
  onClear: () => void;
}

/** 会議一覧の上：使われているタグを並べ、押して選ぶ（もう一度押すと外す）。 */
export function TagFilterBar({ tags, selected, shown, locked, onToggle, onClear }: FilterProps) {
  const id = useId(), list = useRef<HTMLUListElement>(null);
  // 2行までに畳み、あふれるときだけ「すべてのタグを表示」を出す。
  const [expanded, setExpanded] = useState(false), [overflow, setOverflow] = useState(false);
  useLayoutEffect(() => {
    const element = list.current;
    if (!element) return;
    const measure = () => setOverflow(expanded ? true : element.scrollHeight > element.clientHeight + 1);
    measure();
    const observer = new ResizeObserver(measure); observer.observe(element);
    return () => observer.disconnect();
  }, [expanded, tags]);
  if (!tags.length) return null;
  return <div className="tag-filter">
    <div className="tag-filter-head">
      <span id={`${id}-label`} className="tag-filter-label">タグで絞り込み</span>
      {selected.length > 0 && <button type="button" className="small-secondary tag-filter-clear" disabled={locked} onClick={onClear}>選択をすべて外す</button>}
    </div>
    <ul ref={list} id={`${id}-list`} className="tag-filter-list" data-collapsed={expanded ? undefined : ""} aria-labelledby={`${id}-label`}>{tags.map(tag => <li key={tag.name}>
      <button type="button" className="tag-filter-chip" aria-pressed={selected.includes(tag.name)} disabled={locked} onClick={() => onToggle(tag.name)}>
        {tag.name}<small aria-label={`${tag.count}件`}>{tag.count}</small>
      </button>
    </li>)}</ul>
    {overflow && <button type="button" className="small-secondary tag-filter-more" aria-expanded={expanded} aria-controls={`${id}-list`} onClick={() => setExpanded(value => !value)}>{expanded ? "一部だけ表示" : `すべてのタグを表示（${tags.length}件）`}</button>}
    <p className="tag-filter-summary" role="status">{selected.length
      ? `${selected.map(name => `「${name}」`).join("")}のどれかが付いた会議を表示しています（${shown}件）。`
      : ""}</p>
  </div>;
}
