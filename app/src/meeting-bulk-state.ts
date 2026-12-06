/** 会議一覧の複数選択の判定。画面に依存しない。 */
export interface BulkRowInfo { id: string; title: string; hasAudio: boolean }

export interface BulkSummaryInput {
  /** 一覧にある会議すべて（検索で隠れた会議を含む）。一覧の並びのまま。 */
  rows: readonly BulkRowInfo[];
  /** いま一覧に見えている会議。 */
  visible: ReadonlySet<string>;
  selected: ReadonlySet<string>;
  /** 選べない理由。選べるなら null。 */
  reason: (id: string) => string | null;
  /** 音声が残っているか。 */
  hasAudio: (id: string) => boolean;
}

export interface BulkSummary {
  /** 実際に処理の対象になる会議（選んでいて、選べる状態のもの）。 */
  chosen: BulkRowInfo[];
  withAudio: BulkRowInfo[];
  withoutAudio: BulkRowInfo[];
  /** 選んでいるが、検索で見えていない会議の数。 */
  hidden: number;
  /** 音声のみ削除の対象。音声のない会議を含むと空になる。 */
  audioTargets: BulkRowInfo[];
  /** 音声のみ削除を使えない理由。 */
  audioReason: string | null;
}

export function bulkSummary(input: BulkSummaryInput): BulkSummary {
  const chosen = input.rows.filter(row => input.selected.has(row.id) && input.reason(row.id) === null);
  const withAudio = chosen.filter(row => input.hasAudio(row.id));
  const withoutAudio = chosen.filter(row => !input.hasAudio(row.id));
  return {
    chosen, withAudio, withoutAudio,
    hidden: chosen.filter(row => !input.visible.has(row.id)).length,
    audioTargets: withoutAudio.length ? [] : withAudio,
    audioReason: chosen.length === 0 || withoutAudio.length === 0 ? null
      : `音声のない会議（${withoutAudio.length}件）を選んでいるため、音声のみ削除は使えません。`,
  };
}

/** 一覧に見えている会議の「すべて選択」。選べる会議だけを対象にし、隠れた会議の選択には触れない。 */
export function selectAllVisible(selected: ReadonlySet<string>, rows: readonly BulkRowInfo[], visible: ReadonlySet<string>, reason: (id: string) => string | null, on: boolean): Set<string> {
  const next = new Set(selected);
  for (const row of rows) {
    if (!visible.has(row.id) || reason(row.id) !== null) continue;
    if (on) next.add(row.id); else next.delete(row.id);
  }
  return next;
}
