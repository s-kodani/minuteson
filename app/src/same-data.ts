/** 定期照会の応答は、内容が同じでも毎回新しいオブジェクトになる。内容まで同じかを調べて、
 * 前の参照を保つ（state を更新せず、再描画しない）ために使う。
 * 値・配列・素のオブジェクト・Map だけを中身で比べる。それ以外は同じ参照でなければ
 * 「違う」とし、変化を取りこぼさない側に倒す。 */
export function sameData(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  const prototype = Object.getPrototypeOf(a);
  if (Object.getPrototypeOf(b) !== prototype) return false;
  if (Array.isArray(a)) {
    const other = b as unknown[];
    return a.length === other.length && a.every((value, index) => sameData(value, other[index]));
  }
  if (a instanceof Map) {
    const other = b as Map<unknown, unknown>;
    return a.size === other.size && [...a].every(([key, value]) => other.has(key) && sameData(value, other.get(key)));
  }
  if (prototype !== Object.prototype && prototype !== null) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(key => Object.hasOwn(b, key)
    && sameData((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]));
}

/** setState の更新関数で使う。内容が同じなら前の値を返し、React に再描画させない。 */
export const keepSame = <T>(previous: T, next: T): T => sameData(previous, next) ? previous : next;

/** 外部の状態置き場で使う。`patch` のすべての項目が今と同じなら、購読者へ知らせなくてよい。 */
export const unchanged = <T extends object>(current: T, patch: Partial<T>): boolean =>
  (Object.keys(patch) as (keyof T)[]).every(key => sameData(current[key], patch[key]));
