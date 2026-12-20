import type { VersionedDraft } from "./draft-save.ts";

export interface MinutesPromptPreferences {
  schemaVersion: 1;
  extractPrompt: string;
  citations: boolean;
}
export interface MinutesPromptSnapshot extends VersionedDraft<MinutesPromptPreferences> {
  defaults: MinutesPromptPreferences;
}
export function promptValidation({ extractPrompt: text }: MinutesPromptPreferences): string {
  if (!text.trim()) return "作成用プロンプトを入力してください。";
  if (text.includes("\0")) return "作成用プロンプトに使えない文字が含まれています。入力を確認してください。";
  if (new TextEncoder().encode(text).length > 16 * 1024) return "作成用プロンプトを16,384バイト以内に短くしてください。";
  return "";
}
export const resetPrompt = (value: MinutesPromptPreferences, defaults: MinutesPromptPreferences): MinutesPromptPreferences => ({ ...value, extractPrompt: defaults.extractPrompt });
