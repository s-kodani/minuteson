import { useEffect, useState, useSyncExternalStore } from "react";
import type { DataOperation } from "./data-operation";
import { DeletionExchange } from "./deletion-exchange";
export function useDeletionExchange(notStartedCode: string, operation: Pick<DataOperation, "awaitEvidence">) {
  const [exchange] = useState(() => new DeletionExchange(notStartedCode));
  const state = useSyncExternalStore(exchange.subscribe, exchange.getSnapshot);
  const { unknown } = state;
  // 応答と通知の両方を失うと、合図を待つだけでは受付を確かめられない。分かるまで状態を読み直す。
  useEffect(() => {
    if (!unknown) return;
    operation.awaitEvidence(notStartedCode, true);
    return () => operation.awaitEvidence(notStartedCode, false);
  }, [unknown]);
  return { exchange, ...state, running: exchange.running, pending: exchange.pending, choice: exchange.choice, setUnknown: exchange.setUnknown, setError: exchange.setError, run: exchange.run };
}
