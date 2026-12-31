/** 画面にだけある、下書きへまだ反映していない入力。 */
export interface OpenEdits {
  texts: Record<string, string>;
  name: { value: string; initial: string } | null;
  assignment: object | null;
  structure: object | null;
  adding: boolean;
}

/** 場所ごとに違う条件。 */
export interface UnsavedRule {
  /** `open` は話者名の欄を開いているだけで数える。`changed` は値を変えたときだけ数える。 */
  name: "open" | "changed";
  /** 保存の実行中も数える。 */
  saving: boolean;
  /** 保存の失敗が残っている間も数える。 */
  error: boolean;
}

/** 文字起こしに、読み直しや移動で失ってはいけない未保存の編集があるか。 */
export function hasUnsavedEdits(save: { dirty: boolean; saving: boolean; error: string | null }, edits: OpenEdits, rule: UnsavedRule): boolean {
  return save.dirty || rule.saving && save.saving || rule.error && !!save.error
    || Object.keys(edits.texts).length > 0
    || !!edits.name && (rule.name === "open" || edits.name.value !== edits.name.initial)
    || !!edits.assignment || !!edits.structure || edits.adding;
}
