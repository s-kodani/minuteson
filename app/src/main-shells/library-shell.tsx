import { lazy, memo, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { isTauri } from "../ipc";
import { JobList } from "../job-list";
import { formatMeetingDuration } from "../meeting-duration";
import { BulkBar, BulkCheckbox, BulkDialog, BulkSelectAll, BulkToggle, useMeetingBulkSelection, type MeetingBulkActions } from "../meeting-bulk-selection";
import { MeetingTagsInline, TagFilterBar, TagList } from "../meeting-tags";
import type { TagCount } from "../meeting-tags-state";
import { RowMenu } from "../row-menu";
import { ScreenInfo } from "../screen-info";
import { SettingsFooter } from "../settings-footer";
import { ThemeSettingsPanel } from "../theme";
import { IssueNotice } from "../toast";
import { DeferredPanel } from "./deferred-panel";

// 行ごとに書式を作らず、使い回す。表示は toLocaleString("ja-JP") と同じ。
const createdFormat = new Intl.DateTimeFormat("ja-JP", { year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric", second: "numeric" });
function createdText(createdAt: number) {
  const date = new Date(createdAt);
  // format() は日付にできない値で例外を投げるため、以前と同じ「Invalid Date」を出す。
  return Number.isNaN(date.getTime()) ? String(date) : createdFormat.format(date);
}

const VoicePeopleSettings = lazy(() => import("../voice").then(module => ({ default: module.VoicePeopleSettings })));
const MinutesPromptSettings = lazy(() => import("../minutes-prompt-settings").then(module => ({ default: module.MinutesPromptSettings })));
const InternalLogs = lazy(() => import("../internal-logs").then(module => ({ default: module.InternalLogs })));
const ModelInspectionPanel = lazy(() => import("../model-inspection").then(module => ({ default: module.ModelInspectionPanel })));

export interface LibraryPanelsProps {
  settingsVisible: boolean;
  promptsVisible: boolean;
  settingsReady: boolean;
  locked: boolean;
  audioImport: ReactNode;
  model: Omit<ComponentProps<typeof ModelInspectionPanel>, "visible" | "locked">;
  dataSave: ReactNode;
}

// 共通の削除ダイアログより前の位置に固定し、モデル設定とプロンプトは初回表示後もマウントを維持する。
export function LibraryPanels({
  settingsVisible, promptsVisible, settingsReady, locked, audioImport, model, dataSave,
}: LibraryPanelsProps) {
  const [openedSettings, setOpenedSettings] = useState(false);
  const [openedPrompts, setOpenedPrompts] = useState(false);
  useLayoutEffect(() => {
    if (settingsVisible) setOpenedSettings(true);
    if (promptsVisible) setOpenedPrompts(true);
  }, [settingsVisible, promptsVisible]);

  return <>
    {audioImport}
    {settingsVisible && <ScreenInfo label="設定">録音環境、ローカルAI、表示を管理します。</ScreenInfo>}
    {settingsVisible && <ThemeSettingsPanel locked={locked} />}
    {(openedSettings || settingsVisible) && <DeferredPanel visible={settingsVisible}>
      <ModelInspectionPanel {...model} visible={settingsVisible} locked={locked} />
    </DeferredPanel>}
    {promptsVisible && <ScreenInfo label="プロンプト">議事録の作成に使うプロンプトを管理します。</ScreenInfo>}
    {(openedPrompts || promptsVisible) && <DeferredPanel visible={promptsVisible}>
      <MinutesPromptSettings visible={promptsVisible} locked={locked} />
    </DeferredPanel>}
    {dataSave}
    {settingsReady && <SettingsFooter />}
  </>;
}

interface MeetingRow {
  id: string;
  title: string;
  createdAt: number;
  /** 会議の音声の長さ（マイクロ秒）。音声がない・長さを読めないときは null。 */
  durationUs: number | null;
  status: string;
  restored: boolean;
  recoveryWarning: boolean;
  deletionPending: boolean;
  tags: readonly string[];
}

interface LibraryMeetingListProps {
  hidden: boolean;
  locked: boolean;
  meetingError: string;
  restoredOnly: boolean;
  /** 行でタグを付け外しできないとき。「タグを編集」の画面と同じ、書き込みの制限中。 */
  tagsLocked: boolean;
  tagFilter: { tags: readonly TagCount[]; selected: readonly string[]; toggle: (name: string) => void; clear: () => void };
  /** 検索の文字列の控え。一覧が作り直されても引き継ぐ。 */
  searchQuery: RefObject<string>;
  list: {
    rows: readonly MeetingRow[];
    /** 行のメニューの項目。見えている行を描くときだけ作る。 */
    retry: (id: string) => ReactNode;
    menu: (id: string) => ReactNode;
    hasMeetings: boolean;
    status: "loading" | "ready" | "failed";
    error: string;
    diagnosticError: string;
    diagnostics: readonly { reason: string; message: string }[];
  };
  actions: {
    select: (id: string) => void;
    reload: () => void;
    clearRestoredFilter: () => void;
    trackMenu: (id: string, open: boolean) => void;
    editTags: (id: string) => void;
  };
  bulk: MeetingBulkActions;
  selectHost: HTMLDivElement | null;
  /** Where the audio import and selection buttons mount, beside the search box. */
  actionHosts: { import: (node: HTMLDivElement | null) => void; select: (node: HTMLDivElement | null) => void };
}

export type LibraryShellProps =
  | ({ screen: "meetings" } & LibraryMeetingListProps)
  | { screen: "voices"; locked: boolean }
  | { screen: "logs" | "settings" | "prompts" }
  | { screen: "jobs"; jobs: ComponentProps<typeof JobList> };

export function LibraryShell(props: LibraryShellProps) {
  switch (props.screen) {
    case "voices":
      return <DeferredPanel><VoicePeopleSettings standalone locked={props.locked} /></DeferredPanel>;
    case "logs":
      return <DeferredPanel><InternalLogs /></DeferredPanel>;
    case "jobs":
      return <JobList {...props.jobs} />;
    case "settings":
    case "prompts":
      return null;
    case "meetings":
      return <LibraryMeetingList {...props} />;
  }
}

function LibraryMeetingList({ hidden, locked, meetingError, restoredOnly, tagsLocked, tagFilter, searchQuery, list, actions, bulk: bulkActions, selectHost, actionHosts }: LibraryMeetingListProps) {
  // 検索の文字列は一覧が持つ。入力のたびにメイン画面全体を描き直さないため。
  const [query, setQuery] = useState(searchQuery.current);
  const needle = query.toLocaleLowerCase("ja-JP");
  const rows = useMemo(() => list.rows.filter(row => row.title.toLocaleLowerCase("ja-JP").includes(needle)), [list.rows, needle]);
  const visibleIds = useMemo(() => rows.map(row => row.id), [rows]);
  const bulk = useMeetingBulkSelection({ actions: bulkActions, visibleIds, hidden });
  const selecting = bulk.selecting;
  const section = useRef<HTMLElement>(null);
  const tagRemoval = useRowTagRemoval(section, hidden, rows);
  return <section ref={section} className="meetings-card" aria-label="保存済み会議" hidden={hidden}>
    <p className="sr-only" role="status">{tagRemoval.notice}</p>
    <div className="card-head meeting-search-row"><input type="search" className="meeting-search" aria-label="会議名を検索" placeholder="会議名を検索" value={query} onChange={event => { searchQuery.current = event.target.value; setQuery(event.target.value); }} /><div className="meeting-list-heading-actions"><div ref={actionHosts.import} /><div ref={actionHosts.select} /></div></div>
    {!hidden && selectHost && (rows.length > 0 || selecting) && createPortal(<BulkToggle bulk={bulk} disabled={!isTauri() || (locked && !selecting)} />, selectHost)}
    <TagFilterBar tags={tagFilter.tags} selected={tagFilter.selected} shown={rows.length} locked={locked} onToggle={tagFilter.toggle} onClear={tagFilter.clear} />
    {selecting && <BulkBar bulk={bulk} disabled={locked} />}
    {!hidden && <IssueNotice scope="main" type="meeting-operation" label="会議の操作" message={meetingError} />}
    {restoredOnly && <p className="meeting-list-notice">今回復元した会議を表示しています。<button type="button" className="small-secondary" data-screen-navigation disabled={locked} onClick={actions.clearRestoredFilter}>すべての会議を表示</button></p>}
    {list.status === "loading" && <p className="empty-meetings" role="status">保存済み会議を読み込んでいます。</p>}
    {list.status === "failed" && <p className="meeting-list-notice" role="status">会議一覧を取得できませんでした。{list.hasMeetings && "前回取得した一覧を表示しています。"}再読込してください。<button type="button" className="small-secondary" disabled={!isTauri() || locked} onClick={actions.reload}>再読込</button></p>}
    <IssueNotice scope="main" type="meeting-list" label="会議一覧" message={list.error} />
    {list.status === "ready" && list.diagnosticError && <p className="meeting-list-notice" role="status">会議の利用状態を取得できませんでした。再読込してください。<button type="button" className="small-secondary" disabled={!isTauri() || locked} onClick={actions.reload}>再読込</button></p>}
    {list.diagnostics.map(item => <p key={`${item.reason}:${item.message}`} className="meeting-list-notice" role="status">{item.message}</p>)}
    <VisibleOnly hidden={hidden} render={() => rows.length === 0 ? list.status === "ready" && <p className="empty-meetings">{query || tagFilter.selected.length ? "条件に合う会議はありません。" : restoredOnly ? "対象の復元会議は現在の一覧にありません。" : "保存済み会議はありません。"}</p> : <div className="meeting-table-frame" role="region" aria-label="会議一覧の表（横にスクロールできます）" tabIndex={0} data-selecting={selecting || undefined}>
      <table className="meeting-table"><thead><tr>
          {selecting ? <th scope="col" colSpan={2} className="bulk-head"><BulkSelectAll bulk={bulk} /></th> : <th scope="col">会議名</th>}
          <th scope="col">時間</th><th scope="col">作成日時</th><th scope="col">状態</th>{!selecting && <th scope="col"><span className="sr-only">操作</span></th>}</tr></thead>
        <tbody>{rows.map(row => {
          const reason = selecting ? bulk.reasonOf(row.id) : null, audioNote = selecting && !reason ? bulk.audioNote(row.id) : null;
          const noteId = `bulk-note-${row.id}`;
          return <tr key={row.id} data-meeting-id={row.id} data-selected={selecting && bulk.selected.has(row.id) && !reason ? "true" : undefined} data-blocked={reason ? "true" : undefined}>
            {selecting && <td className="bulk-cell"><BulkCheckbox bulk={bulk} id={row.id} title={row.title} describedBy={reason || audioNote ? noteId : undefined} /></td>}
            <td><button type="button" className="meeting-name" data-screen-navigation onClick={() => actions.select(row.id)} disabled={locked}>{row.title}</button>{row.restored && <small className="restore-badge">バックアップから復元</small>}{selecting ? <TagList names={row.tags} /> : <MeetingTagsInline meetingId={row.id} attached={row.tags} registry={tagFilter.tags} locked={tagsLocked} row={tagRemoval.row(row)} />}
              {(reason || audioNote) && <small id={noteId} className="bulk-reason" data-blocked={reason ? "true" : undefined}>{reason ? `選べません：${reason}` : audioNote}</small>}</td>
            <td className="meeting-duration"><MeetingDuration durationUs={row.durationUs} /></td>
            <td className="meeting-date">{createdText(row.createdAt)}</td>
            <td><span className="state-pill">{row.status}</span>{row.recoveryWarning && <small role="status">保存状態を確認できません。表示は前回取得した状態です。</small>}</td>
            {!selecting && <td><RowMenu label={`${row.title}の操作`} disabled={locked} onOpenChange={open => actions.trackMenu(row.id, open)}>
              <button type="button" role="menuitem" data-screen-navigation onClick={() => actions.select(row.id)} disabled={locked}>開く</button>
              {list.retry(row.id)}
              <button type="button" role="menuitem" onClick={() => actions.editTags(row.id)} disabled={locked}>タグを編集</button>
              {list.menu(row.id)}{row.deletionPending && <span role="status">会議の削除が完了していません。</span>}
            </RowMenu></td>}
          </tr>;
        })}</tbody>
      </table>
    </div>} />
    <BulkDialog bulk={bulk} />
  </section>;
}

/** 会議の詳細などで一覧が見えない間は、会議の数だけある行を描き直さない。描いた行は残すので、
 * 一覧へ戻ったときのスクロール位置は変わらない。見えないまま始まったら、見えるまで行を作らない。 */
const VisibleOnly = memo(function VisibleOnly({ hidden, render }: { hidden: boolean; render: () => ReactNode }) {
  return hidden ? null : render();
}, (_previous, next) => next.hidden);

/** 行の「×」で外した結果の読み上げとフォーカス。絞り込みで行が消えると行の部品もなくなるので、一覧で扱う。 */
function useRowTagRemoval(section: RefObject<HTMLElement | null>, hidden: boolean, rows: readonly MeetingRow[]) {
  const [removal, setRemoval] = useState<{ id: string; notice: string; nearby: readonly string[] } | null>(null);
  useLayoutEffect(() => {
    const root = section.current;
    if (!removal || !root || hidden || rows.some(row => row.id === removal.id)) return;
    // 保存を待つ間に利用者が別の操作へ移っていたら、フォーカスは移さない。
    const active = document.activeElement;
    if (active && active !== document.body && !active.contains(root) && !active.matches(".meeting-table-frame")) return;
    // 次の会議名、なければ前の会議名。会議が残らなければ検索欄。
    const next = removal.nearby.find(id => rows.some(row => row.id === id));
    root.querySelector<HTMLElement>(next ? `tr[data-meeting-id="${CSS.escape(next)}"] .meeting-name` : ".meeting-search")?.focus();
  }, [removal]);
  return {
    notice: removal?.notice ?? "",
    row: ({ id, title }: MeetingRow) => ({
      title,
      removing: () => setRemoval(null),
      removed: (name: string) => {
        const ids = rows.map(row => row.id), at = ids.indexOf(id);
        setRemoval({ id, notice: `「${title}」のタグ「${name}」を外しました。`, nearby: [...ids.slice(at + 1), ...ids.slice(0, at).reverse()] });
      },
    }),
  };
}

function MeetingDuration({ durationUs }: { durationUs: number | null }) {
  const text = formatMeetingDuration(durationUs);
  return <><span aria-hidden="true">{text.visible}</span><span className="sr-only">{text.spoken}</span></>;
}
