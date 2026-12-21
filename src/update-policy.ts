const HOUR = 3_600_000;
const DAY = 24 * HOUR;
export const STARTUP_DELAY = 8_000;
export const AUTO_KEY = "hub-update-auto";
export const STATE_KEY = "hub-update-state";

export type UpdateMemory = {
  installed: string;
  nextCheck: number;
  available?: string;
  skipped?: string;
  later?: { version: string; until: number };
};

// Older versions always wrote the refresh preference on mount. Read it before
// the dashboard's first effects run so existing users can opt in explicitly.
export function initialAutoCheck(storage: Pick<Storage, "getItem">): boolean | null {
  const choice = storage.getItem(AUTO_KEY);
  if (choice !== null) return choice === "on";
  const previous = ["codex-account-hub-auto-refresh", "hub-subscription-auto", "hub-groups",
    "hub-layout-choice", "codex-account-hub-theme-choice", "codex-hub.login-options.v1"];
  return previous.some((key) => storage.getItem(key) !== null) ? null : true;
}

export function readUpdateMemory(raw: string | null, installed: string): UpdateMemory {
  const empty = { installed, nextCheck: 0 };
  if (!raw) return empty;
  try {
    const stored = JSON.parse(raw);
    if (stored.installed !== installed) return empty;
    const valid = (v: unknown): v is string => typeof v === "string" && /^\d+\.\d+\.\d+$/.test(v);
    return {
      installed,
      nextCheck: Number.isFinite(stored.nextCheck) ? stored.nextCheck : 0,
      available: valid(stored.available) ? stored.available : undefined,
      skipped: valid(stored.skipped) ? stored.skipped : undefined,
      later: valid(stored.later?.version) && Number.isFinite(stored.later.until)
        ? { version: stored.later.version, until: stored.later.until } : undefined,
    };
  } catch {
    return empty;
  }
}

// A backwards change to the system clock must not postpone checks indefinitely.
function pending(deadline: number, now: number) {
  return deadline > now && deadline - now <= DAY;
}

export function checkDue(state: UpdateMemory, now: number) {
  return !pending(state.nextCheck, now);
}

export function shouldRemind(state: UpdateMemory, version: string, now: number) {
  return state.skipped !== version &&
    !(state.later?.version === version && pending(state.later.until, now));
}

export function checked(state: UpdateMemory, available: string | undefined, now: number): UpdateMemory {
  return { ...state, available, nextCheck: now + DAY };
}

export function retryLater(state: UpdateMemory, now: number): UpdateMemory {
  return { ...state, nextCheck: now + HOUR };
}

export function dismiss(state: UpdateMemory, version: string, skip: boolean, now: number): UpdateMemory {
  return skip ? { ...state, skipped: version } : { ...state, later: { version, until: now + DAY } };
}
