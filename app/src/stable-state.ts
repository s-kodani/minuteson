import { useState, type Dispatch, type SetStateAction } from "react";
import { sameData } from "./same-data.ts";

/** 内容が変わらない限り `publish` を呼ばない setter を作る。更新関数には直近に渡した値を使う。 */
export function stableSetter<T>(initial: T, publish: (value: T) => void): Dispatch<SetStateAction<T>> {
  let latest = initial;
  return action => {
    const next = typeof action === "function" ? (action as (previous: T) => T)(latest) : action;
    if (sameData(latest, next)) return;
    latest = next;
    publish(next);
  };
}

/** 定期照会の経路で使う useState。同じ内容のときは React の setter 自体を呼ばない。
 * 前の値を返すだけでは足りない：React は再描画しない更新もキューに積み、次に描画するまで
 * （更新関数が閉じ込めた応答ごと）保持するため、待機中にメモリが増え続ける。 */
export function useStableState<T>(initial: T | (() => T)): [T, Dispatch<SetStateAction<T>>] {
  const [state, setState] = useState(initial);
  const [setStable] = useState(() => stableSetter(state, value => setState(() => value)));
  return [state, setStable];
}
