import { isSnapshotStale, ordinaryGroup, snapshotForAccount } from "./dashboard-state";
import type { LimitWindow, SavedAccount, UsageSnapshot } from "./types";

export interface HudSettings {
  enabled: boolean;
  style: "ball" | "bar";
  alwaysOnTop: boolean;
  snap: boolean;
  opacity: number;
  rememberPosition: boolean;
}

export const DEFAULT_HUD_SETTINGS: HudSettings = {
  enabled: false,
  style: "ball",
  alwaysOnTop: true,
  snap: true,
  opacity: 90,
  rememberPosition: true,
};

export type HudQuota = Pick<LimitWindow, "remainingPercent" | "resetsAt" | "windowDurationMins">;

export interface HudSummary {
  theme: "light" | "dark";
  label: string;
  status: "ready" | "loading" | "signedOut" | "unavailable" | "switching" | "cached" | "stale" | "blocked" | "pending" | "error";
  windows: HudQuota[];
  capturedAt: number | null;
  canRefresh: boolean;
}

interface HudInput {
  theme: HudSummary["theme"];
  now: number;
  currentId: string | null;
  active: SavedAccount | null;
  snapshot: UsageSnapshot | null;
  switching: boolean;
  loading: boolean;
  error: boolean;
  cached: boolean;
  unavailable: boolean;
  busy: boolean;
}

// Keep the floating display independent of the dashboard's reveal-email toggle.
// Never forward account IDs, workspace names, error details or full snapshots.
export function hudSummary(input: HudInput): HudSummary {
  const { theme, currentId, now, switching, loading } = input;
  const account = input.active?.id === currentId ? input.active : null;
  const snapshot = switching ? null : snapshotForAccount(input.snapshot, currentId);
  const alias = account?.alias;
  const email = account?.email || snapshot?.account?.email;
  const label = switching || !currentId ? "Codex" :
    (alias && !alias.includes("@") && alias) || (email?.includes("***") && email) || "Codex 账号";
  const group = snapshot && ordinaryGroup(snapshot);
  const windows = [group?.primary, group?.secondary].flatMap((w) => {
    if (!w) return [];
    const { resetsAt, remainingPercent, windowDurationMins } = w;
    const expired = resetsAt != null && resetsAt * 1000 <= now;
    return [{ resetsAt, windowDurationMins, remainingPercent: expired ? null : remainingPercent }];
  });
  let status: HudSummary["status"];
  if (switching) status = "switching";
  else if (loading) status = "loading";
  else if (input.unavailable) status = "unavailable";
  else if (!snapshot && input.error) status = "error";
  else if (!currentId) status = "signedOut";
  else if (!snapshot) status = "pending";
  else if (isSnapshotStale(snapshot, now)) status = "stale";
  else if (input.cached || input.error) status = "cached";
  else if (windows.length && windows.every(w => w.resetsAt != null && w.resetsAt * 1000 <= now)) status = "pending";
  else if (snapshot.ordinaryUsageAllowed === false || group?.spendControlReached || group?.reason) status = "blocked";
  else if (!windows.some(w => w.remainingPercent != null)) status = "pending";
  else status = "ready";
  return {
    theme, label, status, windows, capturedAt: snapshot?.capturedAt ?? null,
    canRefresh: !input.busy && !loading && !switching && !input.unavailable,
  };
}
