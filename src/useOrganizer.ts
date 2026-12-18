import { useCallback, useEffect, useRef, useState } from "react";
import { organize, readGroups, readHistory, readSubscriptionDates, sample, retention } from "./organize";
import type { Order, History } from "./organize";
import type { SavedAccount, UsageSnapshot } from "./types";

const GROUPS = "hub-groups",
  SUBSCRIPTIONS = "hub-subscription-dates",
  HISTORY = "hub-history",
  ENABLED = "hub-tracking";
const clock = () => Math.floor(Date.now() / 1000);
function without<T>(values: Record<string, T>, id: string) {
  const copy = { ...values };
  delete copy[id];
  return copy;
}

export function useOrganizer(
  accounts: SavedAccount[],
  usage: Record<string, { snapshot: UsageSnapshot | null }>,
  now: number,
) {
  const [group, setGroup] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [order, setOrder] = useState<Order>("active");
  const [groups, setGroups] = useState(() => readGroups(localStorage.getItem(GROUPS)));
  const [dates, setDates] = useState(() => readSubscriptionDates(localStorage.getItem(SUBSCRIPTIONS)));
  const [tracking, setTracking] = useState(() => localStorage.getItem(ENABLED) === "on");
  const [history, setHistory] = useState<History>(() => readHistory(localStorage.getItem(HISTORY), clock()));
  const [writeError, setWriteError] = useState(false);
  const enabled = useRef(tracking);
  enabled.current = tracking;
  useEffect(() => {
    try {
      if (!Object.keys(history).length) localStorage.removeItem(HISTORY);
      localStorage.setItem(GROUPS, JSON.stringify(groups));
      if (Object.keys(dates).length) localStorage.setItem(SUBSCRIPTIONS, JSON.stringify(dates));
      else localStorage.removeItem(SUBSCRIPTIONS);
      localStorage.setItem(ENABLED, tracking ? "on" : "off");
      if (Object.keys(history).length) localStorage.setItem(HISTORY, JSON.stringify(history));
      setWriteError(false);
    } catch {
      setWriteError(true);
    }
  }, [groups, dates, tracking, history]);
  useEffect(() => {
    const cutoff = Math.floor(now / 1000) - retention;
    if (Object.values(history).some((points) => points[0]?.at <= cutoff)) {
      setHistory((prev) => readHistory(JSON.stringify(prev), clock()));
    }
  }, [now, history]);
  const record = useCallback((snapshot: UsageSnapshot) => {
    if (enabled.current) setHistory((prev) => sample(prev, snapshot, clock()));
  }, []);
  const forget = useCallback((id: string) => {
    setGroups((items) => without(items, id));
    setDates((items) => without(items, id));
    setHistory((items) => without(items, id));
  }, []);
  const names = [...new Set(accounts.map((a) => groups[a.id]).filter(Boolean))].sort((a, b) =>
    a.localeCompare(b, "zh"),
  );
  const reset = useCallback(() => {
    setSearch("");
    setGroup(null);
  }, []);
  const assign = (id: string, value: string) => {
    const name = value.trim();
    setGroups((items) => (name ? { ...items, [id]: name } : without(items, id)));
    reset();
  };
  const rename = (before: string, value: string) => {
    const next = value.trim();
    setGroups((items) =>
      Object.fromEntries(
        Object.entries(items)
          .map(([id, g]) => [id, g === before ? next : g])
          .filter(([, g]) => g),
      ),
    );
    setGroup(next || null);
  };
  const rows = organize(accounts, usage, groups, group, search, order, now);
  return {
    dates,
    setDate(id: string, date: string | null) {
      setDates((items) => (date ? { ...items, [id]: date } : without(items, id)));
    },
    groups,
    group,
    setGroup,
    names,
    assign,
    rename,
    search,
    setSearch,
    order,
    setOrder,
    rows,
    reset,
    tracking,
    setTracking,
    history,
    record,
    forget,
    writeError,
    clear: () => setHistory({}),
  };
}
export type Organizer = ReturnType<typeof useOrganizer>;
