import type { OnlineSubscription, SavedAccount } from "./types";

type Row = {
  online?: OnlineSubscription;
  loading: boolean;
  error?: string;
  attemptedAt?: number;
  failures?: number;
};
export type SubscriptionRows = Record<string, Row | undefined>;

const hour = 3_600_000;
const day = 24 * hour;

function validFor(id: string, record: OnlineSubscription) {
  return (
    record?.accountId === id &&
    Number.isSafeInteger(record.checkedAt) && record.checkedAt > 0 &&
    Number.isSafeInteger(record.until) && record.until > 0
  );
}

export function mergeSubscriptionCache(rows: SubscriptionRows, cache: Record<string, OnlineSubscription>) {
  const next = { ...rows };
  for (const [id, online] of Object.entries(cache)) {
    // An explicit undefined means this account was deleted while the cache was loading.
    if (!validFor(id, online) || (Object.hasOwn(rows, id) && !rows[id])) continue;
    next[id] = { online, loading: false, ...rows[id] };
  }
  return next;
}

function due(row: Row | undefined, now: number) {
  if (row?.failures) {
    const backoff = Math.min(6 * hour, (hour / 4) * 2 ** (row.failures - 1));
    return now >= (row.attemptedAt ?? 0) + backoff;
  }
  if (!row?.online) return true;
  const { checkedAt, until, graceUntil } = row.online;
  const near = [until, graceUntil].some((end) => end != null && Math.abs(end * 1000 - now) <= day);
  const last = Math.max(checkedAt * 1000, row.attemptedAt ?? 0);
  return now - last >= (near ? 2 * hour : day);
}

// Called only when the single query slot is free. Queued manual requests have priority.
export function nextSubscription(accounts: SavedAccount[], rows: SubscriptionRows, now: number, auto = true) {
  let automatic: string | undefined;
  for (const account of accounts) {
    if (account.identityPending) continue;
    const row = rows[account.id];
    if (row?.loading) return account.id;
    if (auto && !automatic && due(row, now)) automatic = account.id;
  }
  return automatic;
}

export function finishSubscription(
  rows: SubscriptionRows,
  id: string,
  pending: Row,
  result: OnlineSubscription | string,
  attemptedAt: number,
): SubscriptionRows {
  // Deletion or re-adding the same id invalidates the old request.
  if (rows[id] !== pending) return rows;
  if (typeof result !== "string" && validFor(id, result)) {
    return { ...rows, [id]: { online: result, loading: false, attemptedAt } };
  }
  const error = typeof result === "string" ? result : "订阅数据与账号不符，已忽略";
  const failures = (pending.failures ?? 0) + 1;
  return { ...rows, [id]: { online: pending.online, loading: false, error, failures, attemptedAt } };
}
