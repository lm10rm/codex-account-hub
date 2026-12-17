import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { finishSubscription, mergeSubscriptionCache, nextSubscription } from "./subscription-refresh";
import type { SubscriptionRows } from "./subscription-refresh";
import type { OnlineSubscription, SavedAccount } from "./types";

export function useSubscriptions(accounts: SavedAccount[], now: number, enabled: boolean, busy: boolean, auto: boolean) {
  const [rows, setRows] = useState<SubscriptionRows>({});
  const [ready, setReady] = useState(false);
  const [running, setRunning] = useState(false);
  const cache = useRef<Promise<Record<string, OnlineSubscription>> | null>(null);

  useEffect(() => {
    let disposed = false;
    cache.current ??= invoke<Record<string, OnlineSubscription>>("load_subscription_cache").catch(() => ({}));
    void cache.current.then((records) => {
      if (disposed) return;
      cache.current = null;
      setRows((prev) => mergeSubscriptionCache(prev, records));
      setReady(true);
    });
    return () => {
      disposed = true;
    };
  }, []);

  // Reuse the dashboard clock. Completing a request releases the slot for the next account.
  useEffect(() => {
    if (!ready || !enabled || busy || running) return;
    const id = nextSubscription(accounts, rows, now, auto);
    if (!id) return;
    const pending = { ...rows[id], loading: true, error: undefined };
    setRunning(true);
    setRows((prev) => ({ ...prev, [id]: pending }));
    void invoke<OnlineSubscription>("query_subscription", { accountId: id })
      .catch((reason: unknown) => typeof reason === "string" ? reason : "订阅查询失败，请稍后重试")
      .then((result) => {
        const finishedAt = Date.now();
        setRows((prev) => finishSubscription(prev, id, pending, result, finishedAt));
        setRunning(false);
      });
  }, [accounts, now, enabled, busy, auto, ready, running, rows]);

  const refresh = useCallback((id: string) => {
    if (!enabled || !accounts.some((a) => a.id === id && !a.identityPending)) return;
    setRows((prev) => prev[id]?.loading ? prev : { ...prev, [id]: { ...prev[id], loading: true } });
  }, [accounts, enabled]);

  const forget = useCallback((id: string) => {
    setRows((prev) => ({ ...prev, [id]: undefined }));
  }, []);

  return { rows, refresh, forget };
}
