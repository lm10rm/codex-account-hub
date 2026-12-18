export interface OnlineSubscription {
  accountId: string;
  until: number;
  checkedAt: number;
  willRenew?: boolean | null;
  isDelinquent?: boolean | null;
  graceUntil?: number | null;
}

export interface Subscription {
  /** Unix seconds. This is a local observation, not a billing confirmation. */
  until: number;
  checkedAt?: number | null;
}

export interface AccountInfo {
  subscription?: Subscription | null;
  workspaceName?: string | null;
  accountType: string | null;
  email: string | null;
  planType: string | null;
}

export interface LimitWindow {
  usedPercent: number | null;
  remainingPercent: number | null;
  windowDurationMins: number | null;
  resetsAt: number | null;
}

export interface LimitGroup {
  id: string;
  name?: string | null;
  model?: string | null;
  primary: LimitWindow | null;
  secondary: LimitWindow | null;
  reason?: string | null;
  spendControlReached?: boolean | null;
}

export interface UsageSnapshot {
  groups?: LimitGroup[];
  ordinaryUsageAllowed?: boolean | null;
  userVerified?: boolean;
  workspaceVerified?: boolean;
  accountId: string;
  account: AccountInfo | null;
  primary: LimitWindow | null;
  secondary: LimitWindow | null;
  rateLimitReachedType: string | null;
  resetCreditsAvailable: number | null;
  capturedAt: number;
}

export interface RuntimeInfo {
  codexPath: string;
  codexHome: string;
  codexVersion: string;
  source: string;
  canLogin: boolean;
}

export interface SavedAccount {
  id: string;
  identityPending: boolean;
  label: string;
  email: string | null;
  planType: string | null;
  importedAt: number;
  isActive: boolean;
}

export interface SwitchOutcome {
  account: SavedAccount;
  restartRequested: boolean;
  restartSucceeded: boolean;
  codexWasRunning: boolean;
  processesClosed: number;
  restartWarning: string | null;
}

export interface AccountList {
  pausedIds?: string[];
  syncNeeded?: boolean;
  revision?: number;
  accounts: SavedAccount[];
  currentAccountId: string | null;
  access: { mode: string; reason: string | null };
}

export interface ReauthorizationOutcome {
  account: SavedAccount;
  currentAuthUpdated: boolean;
}

export interface RecoveryReport {
  messages: string[];
  needsAttention: boolean;
  restartSuggested: boolean;
}

type DesktopExitCode = "desktop_busy" | "desktop_unavailable" | "desktop_exit_timeout" | "desktop_exit";

export interface AccountError {
  message: string;
  code?: DesktopExitCode | "recovery_required" | "switch_failed";
}

export interface RestartResult {
  succeeded: boolean;
  warning: string | null;
  code?: DesktopExitCode | null;
}

export interface LoginProgress {
  requestId: string;
  phase: "starting" | "queued" | "waiting" | "ready" | "verifying" | "saving" | "cancelling";
}
