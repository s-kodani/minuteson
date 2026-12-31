import { invoke as nativeInvoke, type InvokeArgs, type InvokeOptions } from "@tauri-apps/api/core";
import type { CommandArgs, CommandName } from "./generated/commands";
import { assertCommandArguments } from "./native-command-state.ts";
import { normalizeAppError } from "./app-error.ts";
export * from "@tauri-apps/api/core";

/** 引数が要らない（すべて省略できる）コマンドだけ、引数を省略できる。 */
type CommandRest<C extends CommandName> = Record<string, never> extends CommandArgs<C>
  ? [args?: CommandArgs<C>, options?: InvokeOptions] : [args: CommandArgs<C>, options?: InvokeOptions];
/** コマンド名と引数の組。呼び出し側が戻り値の型を指定しても、名前ごとの引数を型検査できる。 */
export type CommandCall = { [C in CommandName]: [command: C, ...rest: CommandRest<C>] }[CommandName];

/** Preserve native error metadata while making existing Error/String consumers
 * render the user-facing message at the single IPC boundary. */
export async function invoke<T>(...[command, args, options]: CommandCall): Promise<T> {
  assertCommandArguments(command, args);
  try { return await nativeInvoke<T>(command, args as InvokeArgs | undefined, options); }
  catch (cause) { throw normalizeAppError(cause); }
}
