import { listen } from "@tauri-apps/api/event";
/** One cleanup covers every native invalidation channel, including a partial
 * subscribe failure and unsubscribe before the last listener is established. */
export function subscribeInvalidations(events: readonly string[], notify: () => void): Promise<() => void> {
  return subscribeAll(events.map(event => listen(event, notify)));
}

/** 1つでも登録に失敗したら、済んだ登録を解除して失敗にする。 */
export async function subscribeAll(subscriptions: readonly Promise<() => void>[]): Promise<() => void> {
  const results = await Promise.allSettled(subscriptions);
  const stops = results.flatMap(result => result.status === "fulfilled" ? [result.value] : []);
  const failure = results.find(result => result.status === "rejected");
  if (failure?.status === "rejected") { stops.forEach(stop => stop()); throw failure.reason; }
  return () => stops.forEach(stop => stop());
}
