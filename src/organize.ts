import type { SavedAccount, UsageSnapshot } from "./types";
import { isSnapshotStale, ordinaryWindows } from "./dashboard-state";

export type Order = "active" | "name" | "remaining" | "reset";
export type Groups = Record<string, string>;
type UsageMap = Record<string, { snapshot: UsageSnapshot | null; error?: unknown; cached?: boolean } | undefined>;
export type Point = {
  at: number;
  values: [number | null, number | null];
  minutes: [number | null, number | null];
};
export type History = Record<string, Point[]>;
const validId = (id: string) => /^[a-f0-9]{24}$/.test(id);
export const retention = 7 * 86400;

// A manual entry is a local calendar date, never a guessed midnight timestamp.
export function validSubscriptionDate(value: unknown): value is string {
  if (typeof value !== "string" || !/^[2-9]\d{3}-\d{2}-\d{2}$/.test(value)) return false;
  const date = new Date(value + "T00:00:00Z");
  return Number.isFinite(date.getTime()) && date.toISOString().slice(0, 10) === value;
}

export function readSubscriptionDates(raw: string | null): Record<string, string> {
  try {
    const dates = Object.entries(JSON.parse(raw || "{}")).filter(
      ([id, date]) => validId(id) && validSubscriptionDate(date),
    );
    return Object.fromEntries(dates) as Record<string, string>;
  } catch {
    return {};
  }
}

export function readGroups(raw: string | null): Groups {
  try {
    return Object.fromEntries(
      Object.entries(JSON.parse(raw || "{}")).filter(
        ([id, g]) => validId(id) && typeof g === "string" && !!g.trim() && g.length <= 24,
      ),
    ) as Groups;
  } catch {
    return {};
  }
}

export function readHistory(raw: string | null, now: number): History {
  const result: History = {};
  try {
    for (const [id, points] of Object.entries(JSON.parse(raw || "{}"))) {
      if (!validId(id) || !Array.isArray(points)) continue;
      const items = points.filter(
        (p) =>
          p &&
          Number.isInteger(p.at) &&
          p.at > now - retention &&
          p.at <= now &&
          Array.isArray(p.values) &&
          p.values.length === 2 &&
          p.values.every((v: unknown) => v === null || (typeof v === "number" && v >= 0 && v <= 100)) &&
          Array.isArray(p.minutes) &&
          p.minutes.length === 2 &&
          p.minutes.every((v: unknown) => v === null || Number.isSafeInteger(v)),
      );
      if (items.length)
        result[id] = items.slice(-2016).map(({ at, values, minutes }) => ({ at, values, minutes }));
    }
  } catch {
    return {};
  }
  return result;
}

export function sample(history: History, s: UsageSnapshot, now: number): History {
  if (
    !validId(s.accountId) ||
    !Number.isInteger(s.capturedAt) ||
    s.capturedAt <= now - retention ||
    s.capturedAt > now + 60
  )
    return history;
  const [a, b] = ordinaryWindows(s, s.capturedAt * 1000);
  const point: Point = {
    at: s.capturedAt,
    values: [a?.remainingPercent ?? null, b?.remainingPercent ?? null],
    minutes: [a?.windowDurationMins ?? null, b?.windowDurationMins ?? null],
  };
  if (point.values.every((v) => v === null)) return history;
  const points = (history[s.accountId] ?? []).filter((p) => p.at > now - retention);
  const last = points.at(-1);
  if (last && last.at > point.at) return history;
  if (last && Math.floor(last.at / 300) === Math.floor(point.at / 300)) points.pop();
  return { ...history, [s.accountId]: [...points, point].slice(-2016) };
}

export function organize(
  accounts: SavedAccount[],
  usage: UsageMap,
  groups: Groups,
  group: string | null,
  search: string,
  order: Order,
  now = Date.now(),
) {
  const query = search.trim().toLowerCase();
  function metric(id: string) {
    const snap = usage[id]?.snapshot;
    if (!snap || usage[id]?.error || usage[id]?.cached || isSnapshotStale(snap, now)) return null;
    const numbers = ordinaryWindows(snap, now).flatMap((w) => {
      const value = order === "reset" ? w?.resetsAt : w?.remainingPercent;
      return value == null ? [] : [value];
    });
    return !numbers.length ? null : Math.min(...numbers);
  }
  return accounts
    .filter((a) => {
      const snap = usage[a.id]?.snapshot;
      return (
        (group === null || (groups[a.id] ?? "") === group) &&
        [
          a.label,
          a.email,
          snap?.account?.displayEmail,
          a.planType,
          snap?.account?.planType,
          snap?.account?.workspaceName,
          groups[a.id],
          a.id.slice(-6),
        ].some((x) => x?.toLowerCase().includes(query))
      );
    })
    .sort((a, b) => {
      if (order === "active") return Number(b.isActive) - Number(a.isActive);
      if (order === "name") return a.label.localeCompare(b.label, "zh-CN", { numeric: true });
      const x = metric(a.id),
        y = metric(b.id);
      if (x == null || y == null) return Number(x == null) - Number(y == null);
      return order === "remaining" ? y - x : x - y;
    });
}

export function stableRelease(data: unknown, installed: string): string | null {
  if (
    !data ||
    typeof data !== "object" ||
    !("tag_name" in data) ||
    typeof data.tag_name !== "string" ||
    !("draft" in data) ||
    data.draft !== false ||
    !("prerelease" in data) ||
    data.prerelease !== false
  )
    throw Error("unexpected release");
  const tag = data.tag_name;
  if (!/^v?(0|[1-9]\d{0,7})\.(0|[1-9]\d{0,7})\.(0|[1-9]\d{0,7})$/.test(tag)) throw Error("invalid version");
  const remote = tag.replace(/^v/, "").split(".").map(Number);
  const local = installed.split(".").map(Number);
  for (let i = 0; i < 3; i++) if (remote[i] !== local[i]) return remote[i] > local[i] ? tag : null;
  return null;
}
