// IPC の呼び出しの型検査だけを確かめる。どこからも読み込まず、実行もしない（`tsc --noEmit` で確かめる）。
// 型がゆるくなると、`@ts-expect-error` の行が「使われていない指示」として型検査に失敗する。
import type { invoke } from "./ipc.ts";

declare const call: typeof invoke;
declare const name: string;

export async function ipcTypeChecks(jobCommand: "pause_analysis_job" | "resume_analysis_job") {
  await call<unknown>("get_meeting", { id: "meeting" });
  await call<unknown>("get_credits");
  await call<unknown>(jobCommand, { jobId: "job" });
  // @ts-expect-error 登録されていないコマンド名
  await call<unknown>("get_meetin", { id: "meeting" });
  // @ts-expect-error 型のない文字列はコマンド名にできない
  await call<unknown>(name);
  // @ts-expect-error 引数名の違い
  await call<unknown>("get_meeting", { meetingId: "meeting" });
  // @ts-expect-error 余分な引数
  await call<unknown>("get_meeting", { id: "meeting", extra: 1 });
  // @ts-expect-error 必要な引数がない
  await call<unknown>("get_meeting");
  // @ts-expect-error 引数のないコマンドへの引数
  await call<unknown>("get_credits", { id: "meeting" });
  // @ts-expect-error 引数の型の違い
  await call<unknown>("get_meeting", { id: 1 });
}
