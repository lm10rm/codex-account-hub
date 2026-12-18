import type { LimitGroup, SavedAccount, UsageSnapshot } from "./types";

export type AutoRefreshMinutes = 0 | 10 | 30 | 60;

export function parseAutoRefresh(saved: string | null): AutoRefreshMinutes {
  if (saved === null || saved.trim() === "") return 10;
  const minutes = Number(saved);
  return minutes === 0 || minutes === 10 || minutes === 30 || minutes === 60 ? minutes : 10;
}

export function snapshotForAccount(snapshot: UsageSnapshot | null, accountId: string | null) {
  return snapshot && accountId && snapshot.accountId === accountId ? snapshot : null;
}

export function displayAccount(account: SavedAccount, snapshot: UsageSnapshot | null, showEmails = false): SavedAccount {
  // Older indexes used the masked email itself as the default label.
  const alias = account.label === (account.email ?? "Codex 账号") ? "" : account.label;
  const info = snapshotForAccount(snapshot, account.id)?.account;
  return {
    ...account,
    alias,
    email: info?.email ?? account.email,
    label: alias || (showEmails && info?.displayEmail) || account.email || info?.email || "Codex 账号",
  };
}

export function isSnapshotStale(snapshot: UsageSnapshot | null, now: number) {
  return !!snapshot && now - snapshot.capturedAt * 1_000 >= 30 * 60_000;
}

// Older grouped caches also copied the first model's windows to the top level.
// Only ungrouped legacy snapshots can use those fields as ordinary quota.
export function ordinaryGroup(s: UsageSnapshot): LimitGroup | undefined {
  return s.groups?.length
    ? s.groups.find((g) => g.id === "codex")
    : { id: "codex", primary: s.primary, secondary: s.secondary, reason: s.rateLimitReachedType };
}

export function ordinaryWindows(s: UsageSnapshot, now: number) {
  const group = ordinaryGroup(s);
  return [group?.primary, group?.secondary].map((w) =>
    w && (w.resetsAt == null || w.resetsAt * 1000 > now) ? w : null,
  );
}

export function lowQuota(s: UsageSnapshot, now: number) {
  return s.ordinaryUsageAllowed === false ||
    ordinaryWindows(s, now).some((w) => w?.remainingPercent != null && w.remainingPercent <= 10);
}

export function quotaAlert(previous: UsageSnapshot | null, next: UsageSnapshot) {
  if (!previous || previous.accountId !== next.accountId || previous.capturedAt > next.capturedAt) return null;
  if (previous.ordinaryUsageAllowed === false && next.ordinaryUsageAllowed === true) return "recovered";
  if (next.ordinaryUsageAllowed === false) return previous.ordinaryUsageAllowed === false ? null : "blocked";
  return !lowQuota(previous, previous.capturedAt * 1000) && lowQuota(next, next.capturedAt * 1000) ? "low" : null;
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
