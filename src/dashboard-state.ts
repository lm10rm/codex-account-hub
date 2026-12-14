import type { UsageSnapshot } from "./types";

export type AutoRefreshMinutes = 0 | 10 | 30 | 60;

export function parseAutoRefresh(saved: string | null): AutoRefreshMinutes {
  if (saved === null || saved.trim() === "") return 10;
  const minutes = Number(saved);
  return minutes === 0 || minutes === 10 || minutes === 30 || minutes === 60 ? minutes : 10;
}

export function snapshotForAccount(snapshot: UsageSnapshot | null, accountId: string | null) {
  return snapshot && accountId && snapshot.accountId === accountId ? snapshot : null;
}

export function isSnapshotStale(snapshot: UsageSnapshot | null, now: number) {
  return !!snapshot && now - snapshot.capturedAt * 1_000 >= 30 * 60_000;
}

export function quotaAlert(previous: UsageSnapshot | null, next: UsageSnapshot) {
  if (!previous || previous.accountId !== next.accountId || previous.capturedAt > next.capturedAt) return null;
  if (previous.ordinaryUsageAllowed === false && next.ordinaryUsageAllowed === true) return "recovered";
  if (next.ordinaryUsageAllowed === false) return previous.ordinaryUsageAllowed === false ? null : "blocked";
  const low = (s: UsageSnapshot) => [s.primary,s.secondary].some(w => w?.remainingPercent != null && w.remainingPercent <= 10);
  return !low(previous) && low(next) ? "low" : null;
}

export function shareQuery<T>(requests: Map<string, Promise<T>>, key: string, run: () => Promise<T>) {
  const existing = requests.get(key);
  if (existing) return existing;
  const task = run().finally(() => requests.delete(key));
  requests.set(key,task);
  return task;
}

export async function runLimited<T>(items: T[], slots: number, run: (item:T) => Promise<void>) {
  let index = 0;
  await Promise.all(Array.from({ length: Math.min(slots, items.length) }, async () => {
    while (index < items.length) await run(items[index++]);
  }));
}
