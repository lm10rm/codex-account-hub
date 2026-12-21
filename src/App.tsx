import { AddAccount } from "./AddAccount";
import { useLoginFlow, loginOptions } from "./LoginFlow";
import { useOrganizer } from "./useOrganizer";
import { useSubscriptions } from "./useSubscriptions";
import { useUpdates } from "./useUpdates";
import { useHudBridge } from "./useHudBridge";
import { UpdateDialog } from "./Updates";
import { Settings, Trends, GroupPanel } from "./Panels";
import type { Order } from "./organize";
import { Icon } from "./Icon";
import { version } from "../package.json";
import "./workspace.css";
import { Quotas, traySummary } from "./Quotas";
import { SubscriptionDate } from "./SubscriptionDate";
import { Diagnostics } from "./Diagnostics";
import { lowQuota, quotaAlert, shareQuery, runLimited } from "./dashboard-state";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  AccountError,
  AccountList,
  RecoveryReport,
  RestartResult,
  LoginOutcome,
  RuntimeInfo,
  SavedAccount,
  SwitchOutcome,
  UsageSnapshot,
} from "./types";
import { displayAccount, isSnapshotStale, parseAutoRefresh, snapshotForAccount } from "./dashboard-state";
import type { AutoRefreshMinutes } from "./dashboard-state";

type LoadState = "idle" | "loading" | "ready" | "error";
const NOTICE_DURATION_MS = 5_000;
const EXIT_INSTRUCTIONS = "请先保存工作，并保持账号管理器在前台。";
type Theme = "light" | "dark";
type UsageErrorCode =
  | "authentication_required"
  | "authentication_unverified"
  | "account_changed"
  | "timeout"
  | "runtime_unavailable"
  | "network"
  | "incompatible"
  | "rate_limited"
  | "service"
  | "app_server"
  | "local_io"
  | "unknown";
type UsageError = { code: UsageErrorCode; message: string; reauthRequired: boolean; needsRecovery?: boolean };
type SavedUsageState = {
  state: LoadState;
  snapshot: UsageSnapshot | null;
  error: UsageError | null;
  cached?: boolean;
};
type ExitPrompt = { title: string; message: string; canForce: boolean };
type DialogState =
  | { type: "switch"; account: SavedAccount; restartCodex: boolean; exitPrompt?: ExitPrompt; offline?: boolean }
  | { type: "detach"; account: SavedAccount; exitPrompt?: ExitPrompt }
  | { type: "sync"; account: SavedAccount; revision?: number }
  | { type: "delete"; account: SavedAccount }
  | { type: "rename"; account: SavedAccount };

function usageError(reason: unknown): UsageError {
  if (reason && typeof reason === "object" && "message" in reason) {
    const value = reason as Partial<UsageError>;
    return {
      code: value.code ?? "unknown",
      message: String(value.message),
      reauthRequired: Boolean(value.reauthRequired),
      needsRecovery: Boolean(value.needsRecovery),
    };
  }
  return {
    code: "unknown",
    message: reason instanceof Error ? reason.message : String(reason),
    reauthRequired: false,
  };
}

function errorText(reason: unknown) {
  return usageError(reason).message;
}

function accountError(reason: unknown, source: "account" | "switch" = "account"): AccountError {
  const message = errorText(reason);
  if (reason && typeof reason === "object" && "code" in reason) {
    return { message, code: (reason as AccountError).code };
  }
  // Only legacy switches used the same PID error for the desktop and the hub's own CLI.
  const staleChild = source !== "switch" && /遗留子进程 PID \d+.*请重试恢复/.test(message);
  const needsRecovery = [
    "检查并恢复",
    "未完成的认证恢复记录",
    "恢复记录清理失败",
    "恢复原认证失败",
    "无法清理恢复文件",
    "无法清理临时认证文件",
    "临时认证已保留",
    "遗留查询进程仍在运行",
    "账号索引尚未完成迁移",
  ].some((hint) => message.includes(hint));
  return needsRecovery || staleChild ? { message, code: "recovery_required" } : { message };
}

function desktopExitPrompt(
  code: AccountError["code"] | null,
  message: string | null,
  forced: boolean,
): ExitPrompt | undefined {
  if (code === "desktop_busy" || code === "desktop_unavailable") {
    return {
      title: code === "desktop_busy" ? "Codex 仍有活动会话" : "暂时无法退出 Codex",
      message: message || "请检查 Codex 窗口，确认可以退出后再重试。",
      canForce: false,
    };
  }
  const legacyTimeout = code === undefined && message?.startsWith("退出超时：");
  if (!forced && (code === "desktop_exit_timeout" || legacyTimeout)) {
    return {
      title: "Codex 退出超时",
      message: "Codex 仍未退出。请查看 Codex 是否在等待确认，也可从系统托盘退出后重试。强制关闭可能导致未保存的内容丢失。",
      canForce: true,
    };
  }
}

function errorLabel(error: UsageError) {
  if (error.code === "incompatible") return "兼容性检查未通过";
  if (error.code === "authentication_required") return "登录失效";
  if (error.code === "authentication_unverified") return "授权待核验";
  if (error.code === "rate_limited") return "请求过于频繁";
  if (error.code === "service") return "服务暂不可用";
  if (error.code === "timeout") return "查询超时";
  if (error.code === "runtime_unavailable") return "Codex 不可用";
  if (error.code === "network") return "网络异常";
  if (error.code === "local_io") return "本地文件异常";
  if (error.code === "account_changed") return "账号已变化";
  return "读取失败";
}

function initialAutoRefresh(): AutoRefreshMinutes {
  return parseAutoRefresh(window.localStorage.getItem("codex-account-hub-auto-refresh"));
}

function formatCapturedAt(timestamp: number | null) {
  if (!timestamp) return "尚未同步";
  return new Intl.DateTimeFormat("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(new Date(timestamp * 1_000));
}

// The old theme key also stored automatic OS choices. Only persist explicit selections now.
const THEME_KEY = "codex-account-hub-theme-choice";
const LAYOUT_KEY = "hub-layout-choice";

function ExitActions({
  busy,
  forceLabel,
  onCancel,
  onConfirm,
}: {
  busy: boolean;
  forceLabel?: string;
  onCancel: () => void;
  onConfirm: (force: boolean) => void;
}) {
  const [forcing, setForcing] = useState(false);
  const submit = (force: boolean) => {
    setForcing(force);
    onConfirm(force);
  };
  return (
    <div className="dialog-actions">
      <button key={busy ? "busy" : "ready"} className="button ghost" autoFocus disabled={busy} onClick={onCancel}>
        取消
      </button>
      {forceLabel && (
        <button className="button danger" disabled={busy} onClick={() => submit(true)}>
          {busy && forcing ? "正在关闭…" : forceLabel}
        </button>
      )}
      <button className="button primary" disabled={busy} onClick={() => submit(false)}>
        {busy && !forcing ? "正在重试…" : "重试正常退出"}
      </button>
    </div>
  );
}

function shortCode(id: string, accounts: SavedAccount[]) {
  let size = 6;
  while (size < id.length && accounts.some((a) => a.id !== id && a.id.endsWith(id.slice(-size)))) size += 2;
  return id.slice(-size);
}

// Notices can outlive the visibility setting that was active when an operation started.
function noticeName(account: SavedAccount) {
  return account.alias || account.email || "Codex 账号";
}

function identityHint(account: SavedAccount, accounts: SavedAccount[], usage?: SavedUsageState) {
  const workspace = usage?.snapshot?.account?.workspaceName;
  return [account.label, account.alias && account.email, workspace || "工作区暂不可用", "…" + shortCode(account.id, accounts)]
    .filter((value, index, all) => value && all.indexOf(value) === index).join(" · ");
}

function ConfirmDialog({
  dialog,
  identity,
  renameValue,
  busy,
  onRenameValue,
  onCancel,
  onConfirm,
  onOffline,
  damaged,
}: {
  damaged: boolean;
  identity: string;
  onOffline: (offline: boolean) => void;
  dialog: DialogState;
  renameValue: string;
  busy: boolean;
  onRenameValue: (value: string) => void;
  onCancel: () => void;
  onConfirm: (force: boolean) => void;
}) {
  const isRename = dialog.type === "rename";
  const isDelete = dialog.type === "delete";
  const isDetach = dialog.type === "detach";
  const isSync = dialog.type === "sync";
  const exitPrompt = (dialog.type === "switch" || isDetach) && dialog.exitPrompt;
  const title = exitPrompt
    ? exitPrompt.title
    : isDetach ? "退出当前账号并保留授权？"
    : isSync ? "更新已保存授权？"
    : isRename
      ? "设置账号别名"
      : isDelete
        ? `删除 ${dialog.account.label}？`
        : dialog.restartCodex
          ? `切换到 ${dialog.account.label} 并重启？`
          : `仅切换到 ${dialog.account.label}？`;
  return (
    <div className="dialog-backdrop" role="presentation" onMouseDown={onCancel}>
      <section
        className="dialog-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="dialog-title"
        aria-describedby="dialog-identity"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <div className={`dialog-icon ${isDelete || exitPrompt ? "danger" : ""}`}>
          {isDelete || exitPrompt ? "!" : isRename ? "✎" : "↻"}
        </div>
        <h2 id="dialog-title">{title}</h2>
        <span className="identity-hint" id="dialog-identity">{identity}</span>
        {isRename ? (
          <label className="dialog-field">
            <span>本机别名 · 留空使用邮箱</span>
            <input
              autoFocus
              placeholder="例如 工作主号"
              maxLength={80}
              value={renameValue}
              onChange={(event) => onRenameValue(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.nativeEvent.isComposing && !busy) onConfirm(false);
              }}
            />
          </label>
        ) : (
          <p>
            {isDetach
              ? exitPrompt ? exitPrompt.message : `${EXIT_INSTRUCTIONS}管理器会关闭 Codex，核对加密副本，清除本机当前登录并重启。此操作不会请求服务端注销。若在 Codex 里退出登录，已保存的同一授权仍可能失效。`
              : isSync ? "将在线验证此账号，用 Codex 当前登录替换管理器中的旧授权。其他账号不受影响。"
              : isDelete
              ? "将删除保险库中的账号、分组归属、额度缓存和历史记录，不会注销线上账号。最近 5 份加密切换备份可能仍包含此账号。"
              : exitPrompt
                ? `尚未切换到 ${dialog.account.label}。${exitPrompt.message}`
                : dialog.restartCodex
                  ? `${EXIT_INSTRUCTIONS}验证目标账号后，将请求 Codex 正常退出。退出后才会备份登录、切换账号并重启。`
                  : "应用会替换本机 Codex 登录，但不会关闭当前窗口。稍后需要手动重启 Codex 才能完全生效。"}
          </p>
        )}
        {dialog.type === "switch" && damaged && (
          <p role="alert">主认证文件已损坏。继续将加密备份原文件并替换登录。</p>
        )}
        {dialog.type === "switch" && !exitPrompt && (
          <label className="offline-choice">
            <input
              type="checkbox"
              disabled={busy}
              checked={!!dialog.offline}
              onChange={(e) => onOffline(e.target.checked)}
            />
            离线切换，仅核对本地身份。无法确认服务器是否仍接受该授权。
          </label>
        )}
        {exitPrompt ? (
          <ExitActions
            key={exitPrompt.title}
            busy={busy}
            forceLabel={exitPrompt.canForce ? (isDetach ? "强制关闭并退出" : "强制关闭并切换") : undefined}
            onCancel={onCancel}
            onConfirm={onConfirm}
          />
        ) : (
          <div className="dialog-actions">
            <button className="button ghost" onClick={onCancel} disabled={busy}>
              取消
            </button>
            <button
              className={`button ${isDelete ? "danger" : "primary"}`}
              onClick={() => onConfirm(false)}
              disabled={busy}
            >
              {busy
                ? "处理中…"
                : isDetach ? "退出并重启"
                : isSync ? "确认更新"
                : isDelete
                  ? "确认删除"
                  : isRename
                    ? !renameValue.trim() && dialog.account.alias ? "清除别名" : "保存别名"
                    : dialog.restartCodex
                      ? "切换并重启"
                      : "确认切换"}
            </button>
          </div>
        )}
      </section>
    </div>
  );
}

export default function App() {
  const [compact, setCompact] = useState(() => localStorage.getItem(LAYOUT_KEY) !== "detail");
  const [filter, setFilter] = useState<"all" | "low" | "issue">("all");
  const [theme, setTheme] = useState<Theme>(() => localStorage.getItem(THEME_KEY) === "dark" ? "dark" : "light");
  function chooseTheme(next: Theme) {
    setTheme(next);
    localStorage.setItem(THEME_KEY, next);
  }
  const [access, setAccess] = useState<AccountList["access"] | null>(null);
  const [runtimeError, setRuntimeError] = useState<string | null>(null);
  const [restartPrompt, setRestartPrompt] = useState<ExitPrompt>();
  const exitPending = useRef(false);
  const [runtime, setRuntime] = useState<RuntimeInfo | null>(null);
  const [snapshot, setSnapshot] = useState<UsageSnapshot | null>(null);
  const [state, setState] = useState<LoadState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [currentAccountId, setCurrentAccountId] = useState<string | null>(null);
  const currentAccountIdRef = useRef<string | null>(null);
  const [autoRefreshMinutes, setAutoRefreshMinutes] = useState<AutoRefreshMinutes>(initialAutoRefresh);
  const [storedAccounts, setSavedAccounts] = useState<SavedAccount[]>([]);
  const [savedUsage, setSavedUsage] = useState<Record<string, SavedUsageState>>({});
  const [showEmails, setShowEmails] = useState(false);
  const emailAction = showEmails ? "隐藏完整邮箱" : "显示完整邮箱";
  const savedAccounts = useMemo(
    () => storedAccounts.map((a) => displayAccount(a, savedUsage[a.id]?.snapshot ?? null, showEmails)),
    [storedAccounts, savedUsage, showEmails],
  );
  const [refreshingVault, setRefreshingVault] = useState(false);
  const [now, setNow] = useState(Date.now());
  const org = useOrganizer(savedAccounts, savedUsage, now);
  const { record, forget, reset } = org;
  const clearFilters = useCallback(() => {
    setFilter("all");
    reset();
  }, [reset]);
  const [panel, setPanel] = useState<"settings" | "trends" | "manage" | SavedAccount | null>(null);
  const [showDiagnostics, setShowDiagnostics] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [alerts, setAlerts] = useState(() => localStorage.getItem("quota-alerts") === "on");
  const lastLive = useRef<UsageSnapshot | null>(null);
  const requests = useRef(new Map<string, Promise<UsageSnapshot>>());
  const cacheHydrated = useRef(false);
  const fullRefreshInFlight = useRef(false);
  const pendingOperationRefresh = useRef<string[] | null | undefined>(undefined);
  const revision = useRef<number | undefined>(undefined);
  const [syncNeeded, setSyncNeeded] = useState(false);
  const paused = useRef(new Set<string>());
  const vaultRefreshInFlight = useRef(false);
  const backgroundRefreshInFlight = useRef(false);
  const backgroundFailures = useRef(new Map<string, { failures: number; nextAllowedAt: number }>());
  const nextBackgroundRefreshAt = useRef(Date.now() + autoRefreshMinutes * 60_000);
  const autoRefreshMinutesRef = useRef(autoRefreshMinutes);
  const operationBusyRef = useRef(false);
  const [importing, setImporting] = useState(false);
  const [addingAccount, setAddingAccount] = useState(false);
  const [chooseAddition, setChooseAddition] = useState(false);
  const [switchingAccount, setSwitchingAccount] = useState<string | null>(null);
  const [managingAccount, setManagingAccount] = useState<string | null>(null);
  const [openMenu, setOpenMenu] = useState<string | null>(null);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [vaultError, setVaultError] = useState<AccountError | null>(null);
  const [vaultNotice, setVaultNotice] = useState<string | { message: string; accountId: string } | null>(null);
  const addedAccount = vaultNotice && typeof vaultNotice !== "string"
    ? savedAccounts.find((a) => a.id === vaultNotice.accountId && !a.identityPending && !a.vaultIssue)
    : null;
  const { runLogin, loginDialog } = useLoginFlow();
  const [recoveryReport, setRecoveryReport] = useState<RecoveryReport | null>(null);
  const [recovering, setRecovering] = useState(false);
  const [restartNeeded, setRestartNeeded] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const [restartDialog, setRestartDialog] = useState(false);
  const [restartMessage, setRestartMessage] = useState<string | null>(null);
  const [autoSubscriptions, setAutoSubscriptions] = useState(() => {
    const stored = localStorage.getItem("hub-subscription-auto");
    return stored === null ? autoRefreshMinutes !== 0 : stored === "on";
  });
  const readOnly = !access || !!access.reason || !runtime || !!runtimeError;
  const operationBusy =
    updating ||
    importing ||
    chooseAddition ||
    addingAccount ||
    switchingAccount !== null ||
    managingAccount !== null ||
    recovering ||
    restarting;
  const recoveryPending = recoveryReport?.needsAttention && !recoveryReport.vaultOnly;
  const canQuerySubscriptions = !readOnly && !recoveryPending;
  const subscriptionAccounts = useMemo(
    () => savedAccounts.filter((a) => !a.vaultIssue && !savedUsage[a.id]?.error?.reauthRequired),
    [savedAccounts, savedUsage],
  );
  const { rows: subscriptions, refresh: refreshSubscription, forget: forgetSubscription } = useSubscriptions(
    subscriptionAccounts,
    now,
    canQuerySubscriptions,
    operationBusy || state === "loading" || refreshingVault,
    autoSubscriptions,
  );

  useEffect(() => {
    localStorage.setItem("hub-subscription-auto", autoSubscriptions ? "on" : "off");
  }, [autoSubscriptions]);

  useEffect(() => {
    if (!vaultNotice || vaultError || error || addingAccount || importing) return;
    const timer = window.setTimeout(() => setVaultNotice(null), NOTICE_DURATION_MS);
    return () => window.clearTimeout(timer);
  }, [vaultNotice, vaultError, error, addingAccount, importing]);

  useEffect(() => {
    if (!restartMessage || restartNeeded) return;
    const timer = window.setTimeout(() => setRestartMessage(null), NOTICE_DURATION_MS);
    return () => window.clearTimeout(timer);
  }, [restartMessage, restartNeeded]);

  useEffect(() => {
    if (!recoveryReport?.messages.length || recoveryReport.needsAttention) return;
    const timer = window.setTimeout(() => setRecoveryReport(null), NOTICE_DURATION_MS);
    return () => window.clearTimeout(timer);
  }, [recoveryReport]);

  useEffect(() => {
    void invoke<RecoveryReport>("recovery_status")
      .then((report) => {
        setRecoveryReport(report);
        if (report.restartSuggested) setRestartNeeded(true);
      })
      .catch((reason) =>
        setRecoveryReport({ messages: [errorText(reason)], needsAttention: true, restartSuggested: false }),
      );
  }, []);

  const reconcileAccounts = useCallback(async () => {
    const listing = await invoke<AccountList>("list_saved_accounts");
    setAccess(listing.access);
    revision.current = listing.revision;
    setSyncNeeded(!!listing.syncNeeded);
    if (listing.pausedIds) {
      const blocked = new Set(listing.pausedIds);
      for (const id of paused.current) if (!blocked.has(id)) backgroundFailures.current.delete(id);
      paused.current = blocked;
      setSavedUsage((previous) => {
        const next = { ...previous };
        for (const { id } of listing.accounts) {
          if (blocked.has(id) && !previous[id]?.error?.reauthRequired) {
            next[id] = { ...previous[id], state: "error", snapshot: previous[id]?.snapshot ?? null,
              error: { code: "authentication_required", message: "登录失效，已暂停自动刷新。请手动验证或重新授权。", reauthRequired: true } };
          } else if (!blocked.has(id) && previous[id]?.error?.reauthRequired) {
            next[id] = { ...previous[id], state: "idle", error: null };
          }
        }
        return next;
      });
    }
    currentAccountIdRef.current = listing.currentAccountId;
    setCurrentAccountId(listing.currentAccountId);
    setSavedAccounts(listing.accounts);
    setSnapshot((previous) => snapshotForAccount(previous, listing.currentAccountId));
    return listing;
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    window.localStorage.setItem("codex-account-hub-auto-refresh", String(autoRefreshMinutes));
    autoRefreshMinutesRef.current = autoRefreshMinutes;
    nextBackgroundRefreshAt.current =
      autoRefreshMinutes === 0 ? Number.POSITIVE_INFINITY : Date.now() + autoRefreshMinutes * 60_000;
  }, [autoRefreshMinutes]);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    const handleEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpenMenu(null);
        if (!switchingAccount && !managingAccount) setDialog(null);
        if (!restarting) setRestartDialog(false);
      }
    };
    window.addEventListener("keydown", handleEscape);
    return () => window.removeEventListener("keydown", handleEscape);
  }, [managingAccount, switchingAccount, restarting]);

  const requestUsage = useCallback(
    (id: string, active: boolean, background: boolean) =>
      shareQuery(requests.current, id, () =>
        active
          ? invoke<UsageSnapshot>("query_current_usage", { expectedId: id, background })
          : invoke<UsageSnapshot>("query_saved_usage", { accountId: id, background }),
      ),
    [],
  );

  const refreshSavedAccounts = useCallback(
    async (accounts: SavedAccount[], background = false) => {
      const outcomes: Record<string, UsageError | null> = {};
      if (!accounts.length || vaultRefreshInFlight.current) return outcomes;
      vaultRefreshInFlight.current = true;
      setRefreshingVault(true);
      setSavedUsage((previous) => {
        const next = { ...previous };
        for (const account of accounts)
          next[account.id] = {
            ...previous[account.id],
            state: "loading",
            snapshot: previous[account.id]?.snapshot ?? null,
            error: null,
          };
        return next;
      });
      try {
        await runLimited(accounts, background ? 1 : 3, async (account) => {
          if (background && operationBusyRef.current) {
            setSavedUsage((prev) => ({
              ...prev,
              [account.id]: { ...prev[account.id], state: prev[account.id]?.snapshot ? "ready" : "idle" },
            }));
            return;
          }
          try {
            const usage = await requestUsage(account.id, false, background);
            if (!snapshotForAccount(usage, account.id))
              throw { code: "account_changed", message: "额度与账号不一致，请重新刷新", reauthRequired: false };
            setSavedUsage((previous) => ({
              ...previous,
              [account.id]: { state: "ready", snapshot: usage, error: null },
            }));
            paused.current.delete(account.id);
            record(usage);
            backgroundFailures.current.delete(account.id);
            outcomes[account.id] = null;
          } catch (reason) {
            const queryError = usageError(reason);
            if (queryError.reauthRequired) paused.current.add(account.id);
            if (paused.current.has(account.id)) queryError.reauthRequired = true;
            setSavedUsage((previous) => ({
              ...previous,
              [account.id]: {
                state: "error",
                snapshot: previous[account.id]?.snapshot ?? null,
                error: queryError,
              },
            }));
            outcomes[account.id] = queryError;
          }
        });
      } finally {
        vaultRefreshInFlight.current = false;
        setRefreshingVault(false);
      }
      return outcomes;
    },
    [requestUsage, record],
  );

  const refreshCurrentUsage = useCallback(
    async (expectedId: string, background = false): Promise<UsageError | null> => {
      setState("loading");
      setError(null);
      if (expectedId)
        setSavedUsage((previous) => ({
          ...previous,
          [expectedId]: {
            ...previous[expectedId],
            state: "loading",
            snapshot: previous[expectedId]?.snapshot ?? null,
            error: null,
          },
        }));
      try {
        const usage = await requestUsage(expectedId, true, background);
        const listing = await reconcileAccounts();
        if (usage.accountId !== expectedId || listing.currentAccountId !== expectedId) {
          throw { code: "account_changed", message: "查询期间账号已变化，请重新刷新", reauthRequired: false };
        }
        setSavedUsage((previous) => ({
          ...previous,
          [expectedId]: { state: "ready", snapshot: usage, error: null },
        }));
        if (listing.accounts.some((a) => a.id === expectedId)) record(usage);
        setSnapshot(snapshotForAccount(usage, listing.currentAccountId));
        paused.current.delete(usage.accountId);
        backgroundFailures.current.delete(usage.accountId);
        setState("ready");
        return null;
      } catch (reason) {
        const queryError = usageError(reason);
        if (queryError.reauthRequired) paused.current.add(expectedId);
        if (paused.current.has(expectedId)) queryError.reauthRequired = true;
        setError(queryError.message);
        setState("error");
        if (expectedId)
          setSavedUsage((previous) => ({
            ...previous,
            [expectedId]: {
              state: "error",
              snapshot: previous[expectedId]?.snapshot ?? null,
              error: queryError,
            },
          }));
        const listing = await reconcileAccounts().catch(() => undefined);
        if (queryError.reauthRequired && listing?.accounts.some((account) => account.id === expectedId)) {
          setError(null);
        }
        return queryError;
      }
    },
    [reconcileAccounts, requestUsage, record],
  );

  const refresh = useCallback(
    async (afterOperation = false, targets?: string[] | "current"): Promise<void> => {
      if (fullRefreshInFlight.current || vaultRefreshInFlight.current) {
        if (afterOperation && targets !== "current") {
          const pending = pendingOperationRefresh.current;
          pendingOperationRefresh.current = !targets || pending === null ? null : [...new Set([...(pending ?? []), ...targets])];
        }
        return;
      }
      if (!afterOperation && operationBusyRef.current) return;
      fullRefreshInFlight.current = true;
      setState("loading");
      setError(null);
      const cachedUsage = cacheHydrated.current
        ? Promise.resolve<Record<string, UsageSnapshot> | null>(null)
        : invoke<Record<string, UsageSnapshot>>("load_usage_cache").catch(() => null);
      cacheHydrated.current = true;
      try {
        const listing = await reconcileAccounts();
        const accounts = listing.accounts;
        const cached = await cachedUsage;
        if (cached) {
          setSavedUsage((previous) => {
            const next = { ...previous };
            for (const account of accounts) {
              if (account.identityPending) continue;
              const cachedSnapshot = cached[account.id];
              const current = previous[account.id];
              if (
                cachedSnapshot &&
                (!current?.snapshot || cachedSnapshot.capturedAt > current.snapshot.capturedAt)
              ) {
                next[account.id] = { state: current?.error ? "error" : "ready", snapshot: cachedSnapshot, error: current?.error ?? null, cached: true };
              }
            }
            return next;
          });
          const activeSnapshot = listing.currentAccountId
            ? snapshotForAccount(cached[listing.currentAccountId], listing.currentAccountId)
            : null;
          if (activeSnapshot) {
            setSnapshot((current) =>
              !current || activeSnapshot.capturedAt > current.capturedAt ? activeSnapshot : current,
            );
          }
        }
        if (listing.access.reason) {
          setState("idle");
          return;
        }
        try {
          setRuntime(await invoke<RuntimeInfo>("discover_runtime"));
          setRuntimeError(null);
        } catch (reason) {
          setRuntime(null);
          setRuntimeError(errorText(reason));
          setState("error");
          return;
        }
        // Resolve the active ID after reading the local login. A HUD refresh
        // must never query the old account if Codex switched externally.
        const selected = (id: string) => !paused.current.has(id)
          && (targets === "current" ? id === listing.currentAccountId : !targets || targets.includes(id))
          && !accounts.some((a) => a.id === id && a.vaultIssue);
        const active = listing.currentAccountId;
        if (!active || !selected(active)) setState("idle");
        await Promise.all([
          active && selected(active) ? refreshCurrentUsage(active) : Promise.resolve(),
          refreshSavedAccounts(accounts.filter((a) => !a.isActive && !a.identityPending && selected(a.id))),
        ]);
      } catch (reason) {
        setError(errorText(reason));
        setState("error");
      } finally {
        fullRefreshInFlight.current = false;
        const interval = autoRefreshMinutesRef.current;
        if (!targets && interval > 0) nextBackgroundRefreshAt.current = Date.now() + interval * 60_000;
        if (pendingOperationRefresh.current !== undefined) {
          const pending = pendingOperationRefresh.current;
          pendingOperationRefresh.current = undefined;
          queueMicrotask(() => void refresh(true, pending ?? undefined));
        }
      }
    },
    [reconcileAccounts, refreshCurrentUsage, refreshSavedAccounts],
  );

  const refreshAccount = useCallback(
    async (account: SavedAccount): Promise<UsageError | null> => {
      if (operationBusyRef.current || fullRefreshInFlight.current || vaultRefreshInFlight.current) return null;
      fullRefreshInFlight.current = true;
      try {
        const listing = await reconcileAccounts();
        const latest = listing.accounts.find((item) => item.id === account.id);
        if (!latest || latest.identityPending || latest.vaultIssue || listing.access.reason) return null;
        if (latest.isActive) return await refreshCurrentUsage(latest.id);
        const outcomes = await refreshSavedAccounts([latest]);
        return outcomes[latest.id] ?? null;
      } catch (reason) {
        const queryError = usageError(reason);
        setError(queryError.message);
        setState("error");
        return queryError;
      } finally {
        fullRefreshInFlight.current = false;
        if (pendingOperationRefresh.current !== undefined) {
          const pending = pendingOperationRefresh.current;
          pendingOperationRefresh.current = undefined;
          queueMicrotask(() => void refresh(true, pending ?? undefined));
        }
      }
    },
    [reconcileAccounts, refreshCurrentUsage, refreshSavedAccounts, refresh],
  );

  const importCurrent = useCallback(async (expectedRevision = revision.current) => {
    setImporting(true);
    setVaultError(null);
    setVaultNotice(null);
    try {
      const result = await invoke<SavedAccount>("import_current_account", {
        label: null, expectedId: currentAccountIdRef.current, expectedRevision,
      });
      paused.current.delete(result.id);
      clearFilters();
      setVaultNotice({ message: "当前账号已安全保存。", accountId: result.id });
      await refresh(true, [result.id]);
    } catch (reason) {
      setVaultError(accountError(reason));
      await reconcileAccounts().catch(() => undefined);
    } finally {
      setImporting(false);
    }
  }, [refresh, clearFilters, reconcileAccounts]);

  const importedBackups = async (snapshots: UsageSnapshot[], needsRecovery: boolean) => {
    if (needsRecovery) {
      setRecoveryReport({ messages: ["认证临时文件待处理，请检查并恢复。"], needsAttention: true, restartSuggested: false });
    }
    if (snapshots.length) {
      clearFilters();
      setVaultError(null);
      setVaultNotice(null);
      setSavedUsage((previous) => {
        const next = { ...previous };
        for (const snapshot of snapshots) next[snapshot.accountId] = { state: "ready", snapshot, error: null };
        return next;
      });
      for (const snapshot of snapshots) {
        backgroundFailures.current.delete(snapshot.accountId);
        record(snapshot);
      }
    }
    await reconcileAccounts();
  };

  const reportCleanup = useCallback((message: string) => {
    setRecoveryReport({ messages: [message], needsAttention: true, restartSuggested: false });
  }, []);

  const addAccount = useCallback(async () => {
    setAddingAccount(true);
    setVaultError(null);
    setVaultNotice(null);
    try {
      const result = await runLogin<LoginOutcome>("add_account_with_login", { label: null });
      clearFilters();
      setVaultNotice({ message: "新账号已添加并安全保存。", accountId: result.account.id });
      if (result.cleanupPending) reportCleanup("账号已保存，临时文件待清理，无需再次添加。");
      await refresh(true, result.cleanupPending ? [] : [result.account.id]);
    } catch (reason) {
      if (errorText(reason) === "登录已取消") setVaultNotice("登录已取消，临时认证已清理。");
      else setVaultError(accountError(reason));
    } finally {
      setAddingAccount(false);
    }
  }, [refresh, runLogin, clearFilters, reportCleanup]);

  const executeSwitch = useCallback(
    async (request: Extract<DialogState, { type: "switch" }>, force: boolean) => {
      if (exitPending.current || (force && !request.exitPrompt?.canForce)) return;
      exitPending.current = true;
      const { account, restartCodex, offline = false } = request;
      setSwitchingAccount(account.id);
      setVaultError(null);
      setVaultNotice(null);
      setRestartMessage(null);
      try {
        const outcome = await invoke<SwitchOutcome>("switch_saved_account", {
          accountId: account.id,
          restartCodex,
          offline,
          force,
        });
        setVaultNotice(`本地认证已切换到 ${noticeName(account)}。${offline ? "尚未验证在线授权。" : ""}`);
        setRestartNeeded(!outcome.restartSucceeded);
        if (outcome.cleanupPending) reportCleanup("账号已切换，恢复记录待清理。请先重试恢复，无需再次切换。");
        setRestartMessage(
          outcome.cleanupPending ? null : outcome.restartSucceeded
            ? "已检测到 Codex 启动。请在桌面端确认实际登录账号。"
            : outcome.restartWarning
              ? `账号已切换，Codex 重启未完成：${outcome.restartWarning}`
              : "当前登录已更新，可在方便时重启 Codex。",
        );
        setSnapshot(null);
        clearFilters();
        setDialog(null);
        await reconcileAccounts().catch(() => setVaultError({ message: "账号已切换，列表未能更新，请刷新。" }));
        if (!offline && !outcome.cleanupPending) void refresh(true, [account.id]);
      } catch (reason) {
        const failure = accountError(reason, "switch");
        const exitPrompt = desktopExitPrompt(failure.code, failure.message, force);
        if (restartCodex && exitPrompt) {
          setDialog({ ...request, exitPrompt });
        } else {
          setVaultError(failure);
          setDialog(null);
          await reconcileAccounts().catch(() => undefined);
        }
      } finally {
        exitPending.current = false;
        setSwitchingAccount(null);
      }
    },
    [refresh, reconcileAccounts, clearFilters, reportCleanup],
  );

  const executeDetach = useCallback(async (request: Extract<DialogState, { type: "detach" }>, force: boolean) => {
    if (exitPending.current || (force && !request.exitPrompt?.canForce)) return;
    exitPending.current = true;
    setSwitchingAccount(request.account.id);
    setVaultError(null);
    setVaultNotice(null);
    try {
      const result = await invoke<RestartResult>("detach_account", { accountId: request.account.id, force });
      setRestartNeeded(!result.succeeded);
      setRestartMessage(result.warning);
      setDialog(null);
      setSnapshot(null);
      setState("idle");
      setError(null);
      setVaultNotice("已退出本机当前账号，加密授权仍保留在管理器中。");
      await reconcileAccounts();
    } catch (reason) {
      const failure = accountError(reason, "switch");
      const exitPrompt = desktopExitPrompt(failure.code, failure.message, force);
      if (exitPrompt) setDialog({ ...request, exitPrompt });
      else {
        setVaultError(failure);
        setDialog(null);
        await reconcileAccounts().catch(() => undefined);
      }
    } finally {
      exitPending.current = false;
      setSwitchingAccount(null);
    }
  }, [reconcileAccounts]);

  function openAlias(account: SavedAccount) {
    setOpenMenu(null);
    setRenameValue(account.alias ?? "");
    setDialog({ type: "rename", account });
  }

  const executeRename = useCallback(async (account: SavedAccount, label: string) => {
    setManagingAccount(account.id);
    setVaultError(null);
    setVaultNotice(null);
    try {
      const updated = await invoke<SavedAccount>("rename_saved_account", { accountId: account.id, label });
      setSavedAccounts((accounts) =>
        accounts.map((item) => (item.id === account.id ? { ...updated, isActive: item.isActive } : item)),
      );
      setVaultNotice(label ? "账号别名已更新。" : "已清除账号别名。");
    } catch (reason) {
      setVaultError(accountError(reason));
    } finally {
      setManagingAccount(null);
    }
  }, []);

  const reauthorizeAccount = useCallback(
    async (account: SavedAccount) => {
      setOpenMenu(null);
      setManagingAccount(account.id);
      setVaultError(null);
      setVaultNotice(null);
      try {
        const outcome = await runLogin<LoginOutcome>("reauthorize_account", { accountId: account.id },
          identityHint(account, savedAccounts, savedUsage[account.id]));
        paused.current.delete(account.id);
        backgroundFailures.current.delete(account.id);
        setVaultNotice(
          outcome.currentAuthUpdated
            ? `${noticeName(account)} 的当前登录和保险库已更新。请在方便时重启 Codex，让桌面端使用新授权。`
            : `${noticeName(account)} 的保险库凭据已更新。切换到该账号后即可使用新授权。`,
        );
        if (outcome.currentAuthUpdated) {
          setRestartNeeded(true);
          setRestartMessage(null);
        }
        if (outcome.cleanupPending) reportCleanup("新授权已保存，临时文件或恢复记录待清理，无需再次授权。");
        await refresh(true, outcome.cleanupPending ? [] : [outcome.account.id]);
      } catch (reason) {
        if (errorText(reason) === "登录已取消") setVaultNotice("登录已取消，原账号保持不变。");
        else setVaultError(accountError(reason));
      } finally {
        setManagingAccount(null);
      }
    },
    [refresh, runLogin, reportCleanup, savedAccounts, savedUsage],
  );

  const retryRecovery = async () => {
    setRecovering(true);
    setVaultError(null);
    try {
      const report = await invoke<RecoveryReport>("retry_recovery");
      setRecoveryReport(
        report.messages.length ? report : { ...report, messages: ["恢复检查完成，没有待处理的问题。"] },
      );
      if (report.restartSuggested) setRestartNeeded(true);
      if (!report.needsAttention) {
        setSavedUsage((previous) => {
          const next = { ...previous };
          for (const [id, usage] of Object.entries(previous)) {
            if (usage.error?.needsRecovery) next[id] = { ...usage, state: "idle", error: null };
          }
          return next;
        });
      }
      await refresh(true);
    } catch (reason) {
      setRecoveryReport({ messages: [errorText(reason)], needsAttention: true, restartSuggested: false });
    } finally {
      setRecovering(false);
    }
  };

  const executeRestart = async (force: boolean) => {
    if (exitPending.current || (force && !restartPrompt?.canForce)) return;
    exitPending.current = true;
    setRestarting(true);
    try {
      const result = await invoke<RestartResult>("restart_codex", { force });
      const exitPrompt = desktopExitPrompt(result.code, result.warning, force);
      if (!result.succeeded && exitPrompt) {
        setRestartPrompt(exitPrompt);
        return;
      }
      setRestartDialog(false);
      setRestartNeeded(!result.succeeded);
      setRestartMessage(
        result.succeeded
          ? "已检测到 Codex 启动，账号认证保持不变。"
          : (result.warning ?? "Codex 未能启动，请重试。"),
      );
    } catch (reason) {
      setRestartNeeded(true);
      setRestartMessage(errorText(reason));
      setRestartDialog(false);
    } finally {
      exitPending.current = false;
      setRestarting(false);
    }
  };

  const executeDelete = useCallback(
    async (account: SavedAccount) => {
      setManagingAccount(account.id);
      setVaultError(null);
      setVaultNotice(null);
      try {
        const warning = await invoke<string | null>("delete_saved_account", { accountId: account.id });
        forget(account.id);
        forgetSubscription(account.id);
        clearFilters();
        setSavedAccounts((accounts) => accounts.filter((item) => item.id !== account.id));
        setSavedUsage((usage) => {
          const next = { ...usage };
          delete next[account.id];
          return next;
        });
        if (warning) setVaultError({ message: `${noticeName(account)} 已移出账号列表。${warning}。` });
        else setVaultNotice(`${noticeName(account)} 已从本机保险库删除。`);
      } catch (reason) {
        setVaultError(accountError(reason));
      } finally {
        setManagingAccount(null);
      }
    },
    [forget, forgetSubscription, clearFilters],
  );

  const confirmDialog = useCallback(async (force: boolean) => {
    if (!dialog) return;
    setOpenMenu(null);
    const current = dialog;
    if (current.type === "switch") return executeSwitch(current, force);
    if (current.type === "detach") return executeDetach(current, force);
    if (current.type === "sync") {
      setDialog(null);
      if (current.account.id !== currentAccountIdRef.current) return setVaultError({ message: "登录已变化，请刷新后重试" });
      if (current.revision !== revision.current) return setVaultError({ message: "登录已变化，请核对后重新确认" });
      return importCurrent(current.revision);
    }
    if (current.type === "delete") await executeDelete(current.account);
    if (current.type === "rename") await executeRename(current.account, renameValue.trim());
    setDialog(null);
  }, [dialog, executeDelete, executeRename, executeSwitch, executeDetach, importCurrent, renameValue]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen("tray-refresh-requested", () => void refresh()).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [refresh]);

  const sortedAccounts = useMemo(
    () => [...savedAccounts].sort((left, right) => Number(right.isActive) - Number(left.isActive)),
    [savedAccounts],
  );
  const activeAccount = sortedAccounts.find((account) => account.isActive) ?? null;
  operationBusyRef.current = operationBusy;
  const currentSnapshot = snapshotForAccount(snapshot, currentAccountId);
  const currentName = activeAccount?.label || (showEmails && currentSnapshot?.account?.displayEmail)
    || currentSnapshot?.account?.email || "未识别当前账号";

  const runBackgroundRefresh = useCallback(async () => {
    if (
      autoRefreshMinutesRef.current === 0 ||
      backgroundRefreshInFlight.current ||
      operationBusyRef.current ||
      fullRefreshInFlight.current ||
      vaultRefreshInFlight.current
    )
      return;

    backgroundRefreshInFlight.current = true;
    fullRefreshInFlight.current = true;
    try {
      const listing = await reconcileAccounts();
      if (listing.access.reason || operationBusyRef.current) return;
      const due = (id: string) => !paused.current.has(id) && (backgroundFailures.current.get(id)?.nextAllowedAt ?? 0) <= Date.now()
        && !listing.accounts.some((a) => a.id === id && a.vaultIssue);
      const active = listing.currentAccountId;
      const saved = listing.accounts.filter((a) => !a.isActive && !a.identityPending && due(a.id));
      const [currentError, outcomes] = await Promise.all([
        active && due(active) ? refreshCurrentUsage(active, true) : Promise.resolve(null),
        refreshSavedAccounts(saved, true),
      ]);
      if (active && currentError) outcomes[active] = currentError;
      for (const [id, queryError] of Object.entries(outcomes)) {
        if (!queryError) continue;
        const failures = (backgroundFailures.current.get(id)?.failures ?? 0) + 1;
        const delay = queryError.reauthRequired
          ? Number.POSITIVE_INFINITY
          : Math.min(6 * 60 * 60_000, 10 * 60_000 * 2 ** (failures - 1));
        backgroundFailures.current.set(id, { failures, nextAllowedAt: Date.now() + delay });
      }
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      backgroundRefreshInFlight.current = false;
      fullRefreshInFlight.current = false;
      if (pendingOperationRefresh.current !== undefined) {
        const pending = pendingOperationRefresh.current;
        pendingOperationRefresh.current = undefined;
        queueMicrotask(() => void refresh(true, pending ?? undefined));
      }
    }
  }, [reconcileAccounts, refreshCurrentUsage, refreshSavedAccounts, refresh]);

  useEffect(() => {
    let disposed = false;
    let checking = false;
    let unlisten: (() => void) | undefined;
    const busy = () =>
      operationBusyRef.current ||
      backgroundRefreshInFlight.current ||
      fullRefreshInFlight.current ||
      vaultRefreshInFlight.current;
    const onFocus = async () => {
      if (disposed || checking || busy()) return;
      checking = true;
      try {
        // Native activation only checks local identity. WebView focus also fires after title-bar drags.
        const listing = await invoke<AccountList>("list_saved_accounts");
        if (
          !disposed &&
          !busy() &&
          (listing.currentAccountId !== currentAccountIdRef.current ||
            listing.revision !== revision.current ||
            listing.access.mode !== access?.mode ||
            listing.access.reason !== access?.reason)
        ) {
          const old = currentAccountIdRef.current;
          if (loginOptions().detectChanges) {
            setVaultNotice(!listing.currentAccountId ? "Codex 当前未登录。已保存的账号仍保留在管理器中。"
              : listing.syncNeeded ? "检测到 Codex 登录变化。请核对账号后更新已保存授权。" : "检测到 Codex 登录变化，正在同步账号状态。");
          }
          const targets = [old, listing.currentAccountId].filter((id): id is string => !!id);
          await refresh(false, targets);
        }
      } catch (reason) {
        if (!disposed && !busy()) setError(errorText(reason));
      } finally {
        checking = false;
      }
    };
    void listen("tauri://focus", () => void onFocus(), { target: { kind: "Window", label: "main" } }).then(
      (stop) => {
        if (disposed) stop();
        else unlisten = stop;
      },
    );
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [refresh, access?.mode, access?.reason]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen("background-refresh-clock", () => {
      if (document.hidden) setNow(Date.now());
      if (autoRefreshMinutesRef.current === 0 || Date.now() < nextBackgroundRefreshAt.current) return;
      if (operationBusyRef.current || fullRefreshInFlight.current || vaultRefreshInFlight.current) {
        nextBackgroundRefreshAt.current = Date.now() + 60_000;
        return;
      }
      nextBackgroundRefreshAt.current = Date.now() + autoRefreshMinutesRef.current * 60_000;
      void runBackgroundRefresh();
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [runBackgroundRefresh]);

  const activeUsage = currentAccountId ? savedUsage[currentAccountId] : undefined;
  const live =
    activeUsage?.state === "ready" &&
    !activeUsage.cached &&
    activeUsage.snapshot === currentSnapshot &&
    !isSnapshotStale(currentSnapshot, now) &&
    !readOnly
      ? currentSnapshot
      : null;
  const summary = traySummary(currentSnapshot, !live, now);
  const refreshFromHud = useCallback(() => void refresh(false, "current"), [refresh]);
  useHudBridge({
    theme, now, currentId: currentAccountId, active: activeAccount, snapshot: currentSnapshot,
    switching: switchingAccount !== null,
    loading: state === "loading",
    error: state === "error" || !!activeUsage?.error,
    cached: !live,
    unavailable: readOnly || !!activeAccount?.vaultIssue || !!activeUsage?.error?.reauthRequired,
    busy: operationBusy || refreshingVault,
  }, refreshFromHud);
  useEffect(() => {
    void invoke("update_tray_current_account", { label: currentName, quota: summary }).catch(() => undefined);
  }, [currentName, summary]);

  useEffect(() => {
    if (lastLive.current?.accountId !== currentAccountId || !alerts || readOnly) lastLive.current = null;
    if (!live || !alerts) return;
    const kind = quotaAlert(lastLive.current, live);
    lastLive.current = live;
    if (kind)
      void invoke("notify_quota", { kind }).catch(() =>
        setVaultError((current) => current ?? { message: "额度通知发送失败，请检查 Windows 通知设置。" }),
      );
  }, [live, alerts, currentAccountId, readOnly]);

  const low = (a: SavedAccount) => {
    const usage = savedUsage[a.id];
    return !!usage?.snapshot && !usage.error && !usage.cached && !isSnapshotStale(usage.snapshot, now)
      && lowQuota(usage.snapshot, now);
  };
  const issue = (a: SavedAccount) => a.identityPending || !!a.vaultIssue || !!savedUsage[a.id]?.error;
  const matches = org.rows.filter((a) => filter === "all" || (filter === "low" ? low(a) : issue(a)));
  const refreshing = state === "loading" || refreshingVault;
  const updates = useUpdates(
    operationBusy || refreshing,
    !panel && !dialog && !restartDialog && !showDiagnostics && !loginDialog &&
      !openMenu && !recoveryReport?.needsAttention && !restartNeeded,
    panel === "settings",
  );

  const pickGroup = (name: string) => {
    clearFilters();
    org.setGroup(name);
  };
  const saveAlerts = (on: boolean) => {
    setAlerts(on);
    localStorage.setItem("quota-alerts", on ? "on" : "off");
  };
  const closePanel = () => setPanel(null);

  return (
    <main className={"app-shell" + (compact ? " compact" : "")} onClick={() => setOpenMenu(null)}>
      <aside className="rail" inert={!!dialog || restartDialog}>
        <div className="logo">
          <span>
            <Icon name="terminal" size={23} />
          </span>
          <div>
            Codex<small>Account Hub</small>
          </div>
        </div>
        <nav aria-label="主导航">
          <button className={"nav-item" + (org.group === null ? " selected" : "")} onClick={clearFilters}>
            <Icon name="board" />
            账号看板
          </button>
          <button className="nav-item" onClick={() => setPanel("trends")}>
            <Icon name="chart" />
            额度趋势
          </button>
        </nav>
        <div className="group-caption">账号分组</div>
        <div className="rail-groups">
          {["", ...org.names].map((name) => (
            <button
              key={name}
              title={name || "未分组"}
              className={"nav-item" + (org.group === name ? " selected" : "")}
              onClick={() => pickGroup(name)}
            >
              <Icon name="folder" size={16} />
              <span>{name || "未分组"}</span>
              <small>{savedAccounts.filter((a) => (org.groups[a.id] || "") === name).length}</small>
            </button>
          ))}
          {!org.names.length && <p>点击账号的「•••」分组</p>}
        </div>
        <div className="rail-bottom">
          <button className="nav-item" onClick={() => setShowDiagnostics(true)} disabled={operationBusy}>
            <Icon name="pulse" />
            运行诊断
          </button>
          <button className="nav-item" onClick={() => setPanel("settings")}
            title={updates.badge ? "发现新版本 v" + updates.available : undefined}>
            <Icon name="settings" />
            设置
            {updates.badge && <span className="update-dot" aria-hidden="true" />}
          </button>
          <div className="rail-meta">
            <Icon name="shield" size={15} />
            本地保险库 <span>v{version}</span>
          </div>
        </div>
      </aside>
      <div className="dashboard" inert={!!dialog || restartDialog}>
        <header className="topbar">
          <div className="heading">
            <h1>
              {org.group === null ? "账号看板" : org.group || "未分组"}
              {org.group && (
                <button className="text-action" onClick={() => setPanel("manage")}>
                  管理分组
                </button>
              )}
            </h1>
            <div className="active-line">
              <i className={"status-dot" + (!currentAccountId ? " unknown" : "")} />
              当前登录
              <button className="email-toggle" aria-label={emailAction} title={emailAction}
                aria-pressed={showEmails} onClick={() => setShowEmails((visible) => !visible)}>
                <Icon name={showEmails ? "eye" : "eyeOff"} size={16} />
              </button>
              <strong className={!activeAccount?.alias && currentName.includes("@") ? "email-title" : undefined}
                title={currentName}>{currentName}</strong>
            </div>
          </div>
          <div className="top-actions">
            <button
              className="icon-button"
              aria-label={theme === "dark" ? "切换到浅色模式" : "切换到深色模式"}
              onClick={() => chooseTheme(theme === "dark" ? "light" : "dark")}
            >
              <Icon name={theme === "dark" ? "sun" : "moon"} />
            </button>
            <button
              className="button"
              title="刷新可用账号的额度。登录失效的账号请在更多操作中手动验证。"
              onClick={() => void refresh()}
              disabled={refreshing || operationBusy}
            >
              <span className={refreshing ? "spin" : ""}>
                <Icon name="refresh" size={15} />
              </span>
              {refreshing ? "正在刷新" : "刷新全部"}
            </button>
            <button
              className="button primary"
              onClick={() => setChooseAddition(true)}
              disabled={operationBusy || readOnly}
            >
              <Icon name="plus" />
              {addingAccount ? "等待登录…" : importing ? "正在导入…" : "添加账号"}
            </button>
          </div>
        </header>

        {updates.auto === null && (
          <section className="notice-bar update-choice">
            <p><strong>要自动检查新版本吗？</strong>每天向 GitHub 检查一次，确认后才会下载。</p>
            <button onClick={() => updates.choose(false)}>仅手动检查</button>
            <button onClick={() => updates.choose(true)}>开启自动检查</button>
          </section>
        )}
        {updates.storageError && (
          <section role="alert" className="notice-bar error">
            <p>更新偏好未能保存，重启后请重新确认。</p>
          </section>
        )}
        {(access?.reason || runtimeError) && (
          <section role="alert" className="notice-bar error">
            <span>!</span>
            <p>{access?.reason ? `${access.mode} · ${access.reason}` : `只读模式 · ${runtimeError}`}</p>
            <button disabled={operationBusy} onClick={() => void refresh()}>
              重新检测
            </button>
          </section>
        )}
        {access?.mode === "damaged" && (
          <section role="alert" className="notice-bar error">
            <p>当前认证文件损坏，可从已保存的账号手动恢复。</p>
          </section>
        )}
        {syncNeeded && activeAccount && !activeAccount.vaultIssue && !readOnly && (
          <section className="notice-bar" role="status">
            <p>Codex 当前登录与已保存的授权不同。请核对账号，确认后再更新。</p>
            <button disabled={operationBusy || refreshing} onClick={() => setDialog({ type: "sync", account: activeAccount, revision: revision.current })}>
              更新已保存授权
            </button>
          </section>
        )}
        {chooseAddition && (
          <AddAccount
            canLogin={!!runtime?.canLogin}
            current={activeAccount ? "saved" : currentAccountId ? "available" : "missing"}
            onClose={() => setChooseAddition(false)}
            onLogin={() => { setChooseAddition(false); void addAccount(); }}
            onCurrent={() => { setChooseAddition(false); void importCurrent(); }}
            onImported={importedBackups}
          />
        )}
        {loginDialog}

        {recoveryReport && recoveryReport.messages.length > 0 && (
          <section
            className={`notice-bar recovery-status ${recoveryReport.needsAttention ? "error" : ""}`}
            role="status"
          >
            <span>{recoveryReport.needsAttention ? "!" : "✓"}</span>
            <p>{recoveryReport.messages.join(" ")}</p>
            {recoveryReport.needsAttention ? (
              <button disabled={operationBusy} onClick={() => void retryRecovery()}>
                {recovering ? "正在恢复…" : "重试恢复"}
              </button>
            ) : (
              <button onClick={() => setRecoveryReport(null)}>关闭提示</button>
            )}
          </section>
        )}

        {(restartNeeded || restartMessage) && (
          <section className="notice-bar restart-status" role="status">
            <span>↻</span>
            <p>{restartMessage ?? "当前登录已更新，请在方便时重启 Codex。"}</p>
            {restartNeeded && (
              <button
                onClick={() => {
                  setRestartPrompt(undefined);
                  setRestartDialog(true);
                }}
                disabled={operationBusy || readOnly || !!recoveryPending}
              >
                重新启动 Codex
              </button>
            )}
          </section>
        )}

        {(vaultNotice || vaultError || error) && (
          <section className={`notice-bar ${vaultError || error ? "error" : ""}`}>
            <span>{vaultError || error ? "!" : "✓"}</span>
            <p>{vaultError?.message ?? error ?? (typeof vaultNotice === "string" ? vaultNotice : vaultNotice?.message)}</p>
            {!vaultError && !error && addedAccount && !addedAccount.alias && (
              <button disabled={operationBusy || readOnly} onClick={() => openAlias(addedAccount)}>设置别名</button>
            )}
            {vaultError ? (
              <button onClick={() => setVaultError(null)}>关闭提示</button>
            ) : (
              error && (
                <button disabled={operationBusy} onClick={() => void refresh()}>
                  重试
                </button>
              )
            )}
            {vaultError?.code === "recovery_required" && (
              <button disabled={operationBusy} onClick={() => void retryRecovery()}>
                检查并恢复
              </button>
            )}
          </section>
        )}

        <section className="accounts-section">
          {org.writeError && (
            <section role="alert" className="notice-bar error">
              无法写入本地存储，分组、手动订阅日期或历史变更可能未保存。
            </section>
          )}
          <div className="toolbar">
            <div className="filters">
              {(
                [
                  ["all", "全部", org.rows.length],
                  ["low", "低额度", org.rows.filter(low).length],
                  ["issue", "需处理", org.rows.filter(issue).length],
                ] as const
              ).map(([id, label, count]) => (
                <button key={id} aria-pressed={filter === id} onClick={() => setFilter(id)}>
                  {label}
                  <b>{count}</b>
                </button>
              ))}
            </div>
            <div className="tools">
              <label className="search">
                <Icon name="search" size={15} />
                <input
                  aria-label="搜索账号"
                  type="search"
                  placeholder="别名或邮箱"
                  title="搜索别名、邮箱或工作区"
                  value={org.search}
                  onChange={(e) => org.setSearch(e.target.value)}
                />
              </label>
              <select
                aria-label="排序方式"
                value={org.order}
                onChange={(e) => org.setOrder(e.target.value as Order)}
              >
                <option value="active">当前置顶</option>
                <option value="name">名称顺序</option>
                <option value="remaining">剩余最多</option>
                <option value="reset">最早重置</option>
              </select>

              <div className="layouts">
                {[true, false].map((small) => (
                  <button
                    key={String(small)}
                    aria-pressed={compact === small}
                    title={small ? "紧凑列表" : "详细视图"}
                    aria-label={small ? "紧凑列表" : "详细视图"}
                    onClick={() => {
                      setCompact(small);
                      localStorage.setItem(LAYOUT_KEY, small ? "compact" : "detail");
                    }}
                  >
                    <Icon name={small ? "list" : "card"} />
                  </button>
                ))}
              </div>
            </div>
          </div>
          {!sortedAccounts.length ? (
            <section className="empty-state">
              <div className="empty-icon">
                <Icon name="board" />
              </div>
              <h3>还没有保存账号</h3>
              <p>导入当前登录或通过官方页面添加账号，即可在这里查看剩余额度。</p>
            </section>
          ) : !matches.length ? (
            <section className="empty-state">
              <h3>没有匹配的账号</h3>
              <button className="button ghost" onClick={clearFilters}>
                清除筛选
              </button>
            </section>
          ) : (
            <div className="account-list">
              {matches.map((account) => {
                const usage: SavedUsageState = savedUsage[account.id] ?? {
                  state: account.isActive && state === "loading" ? "loading" : "idle",
                  snapshot: null,
                  error: null,
                };
                const stale = isSnapshotStale(usage.snapshot, now);
                const titleEmail = (showEmails && snapshotForAccount(usage.snapshot, account.id)?.account?.displayEmail)
                  || account.email;
                const plan = usage.snapshot?.account?.planType ?? account.planType;
                const subscription = subscriptions[account.id];
                const blocked = operationBusy || readOnly || account.identityPending || !!account.vaultIssue;
                return (
                  <article className={`account-row ${account.isActive ? "active" : ""}`} key={account.id}>
                    <div className="account-row-heading">
                      <div className="account-identity">
                        <div className={"avatar tint-" + (parseInt(account.id.slice(-2), 16) % 5)}>
                          {Array.from(account.label.trim())[0]?.toUpperCase() || "C"}
                        </div>
                        <div>
                          <div className="account-title">
                            <h3 className={account.alias ? undefined : "email-title"}
                              title={account.alias && titleEmail ? titleEmail : account.label}>
                              {account.label}
                            </h3>
                            <button className="alias-edit" title="设置别名" aria-label={`设置 ${account.label} 的别名`}
                              disabled={blocked} onClick={() => openAlias(account)}>
                              <Icon name="pencil" size={14} />
                            </button>
                            {savedAccounts.some((a) => a.id !== account.id && a.label === account.label) && (
                              <span className="identity-hint">…{shortCode(account.id, savedAccounts)}</span>
                            )}
                            {account.isActive && <span className="active-badge">当前账号</span>}
                          </div>
                          <div className="account-subtitle">
                            {org.groups[account.id] && (
                              <span className="group-label" title={org.groups[account.id]}>
                                {org.groups[account.id]}
                              </span>
                            )}
                            {usage.snapshot?.account?.workspaceName && (
                              <span className="workspace-name" title={usage.snapshot.account.workspaceName}>
                                {usage.snapshot.account.workspaceName}
                              </span>
                            )}
                            <span>{plan?.toUpperCase() ?? "UNKNOWN PLAN"}</span>
                            <span className={`sync-state ${stale ? "stale" : usage.state}`}>
                              {usage.state === "loading"
                                ? "刷新中"
                                : usage.state === "error"
                                  ? usage.snapshot
                                    ? "缓存数据"
                                    : usage.error
                                      ? errorLabel(usage.error)
                                      : "读取失败"
                                  : usage.cached
                                    ? "缓存数据"
                                    : usage.state === "ready"
                                      ? "额度已同步"
                                      : "等待刷新"}
                              {stale ? " · 数据陈旧" : ""}
                            </span>
                            <span>{formatCapturedAt(usage.snapshot?.capturedAt ?? null)}</span>
                          </div>
                          {!account.identityPending && (plan?.toLowerCase() !== "free" || subscription?.online || org.dates[account.id]) && (
                            <SubscriptionDate
                              account={account}
                              online={subscription?.online}
                              loading={!!subscription?.loading}
                              error={subscription?.error}
                              onRefresh={() => refreshSubscription(account.id)}
                              disabled={blocked || !canQuerySubscriptions || !!usage.error?.reauthRequired}
                              automatic={usage.snapshot?.account?.subscription}
                              manual={org.dates[account.id]}
                              now={now}
                              compact={compact}
                              onChange={(date) => org.setDate(account.id, date)}
                            />
                          )}
                        </div>
                      </div>
                      <div className="account-actions">
                        {!account.isActive && !account.identityPending && !usage.error?.reauthRequired && (
                          <button
                            className="button switch-primary"
                            onClick={() => setDialog({ type: "switch", account, restartCodex: true })}
                            disabled={blocked}
                          >
                            <Icon name="swap" size={15} />
                            {switchingAccount === account.id ? "正在切换…" : "切换并重启"}
                          </button>
                        )}
                        <button
                          title="刷新额度"
                          className="icon-button quick-refresh"
                          aria-label={"刷新 " + account.label}
                          disabled={blocked || refreshing}
                          onClick={() => void refreshAccount(account)}
                        >
                          <Icon name="refresh" size={15} />
                        </button>
                        <div className="menu-wrap" onClick={(event) => event.stopPropagation()}>
                          <button
                            className="icon-button menu-trigger"
                            aria-label={`${account.label} 更多操作`}
                            aria-expanded={openMenu === account.id}
                            onClick={(e) => {
                              const box = e.currentTarget.getBoundingClientRect();
                              e.currentTarget.parentElement?.classList.toggle(
                                "above",
                                box.bottom + 260 > window.innerHeight && box.top > 260,
                              );
                              setOpenMenu((value) => (value === account.id ? null : account.id));
                            }}
                            disabled={blocked}
                          >
                            •••
                          </button>
                          {openMenu === account.id && (
                            <div className="account-menu">
                              <button
                                onClick={() => {
                                  setOpenMenu(null);
                                  void refreshAccount(account);
                                }}
                              >
                                <Icon name="refresh" />
                                <span>{usage.error?.reauthRequired ? "手动验证授权" : "刷新额度"}</span>
                              </button>
                              {!account.isActive && !usage.error?.reauthRequired && (
                                <button
                                  onClick={() => {
                                    setOpenMenu(null);
                                    setDialog({ type: "switch", account, restartCodex: false });
                                  }}
                                >
                                  <Icon name="swap" />
                                  <span>仅切换账号</span>
                                </button>
                              )}
                              <button onClick={() => openAlias(account)}>
                                <Icon name="pencil" />
                                <span>设置别名</span>
                              </button>
                              <button
                                onClick={() => {
                                  setOpenMenu(null);
                                  setPanel(account);
                                }}
                              >
                                <Icon name="folder" />
                                <span>设置分组</span>
                              </button>
                              <button
                                disabled={!runtime?.canLogin}
                                onClick={() => void reauthorizeAccount(account)}
                              >
                                <Icon name="arrow" />
                                <span>重新授权</span>
                              </button>
                              {account.isActive && (
                                <button
                                  disabled={syncNeeded || !!usage.error?.reauthRequired || !!recoveryPending}
                                  onClick={() => {
                                    setOpenMenu(null);
                                    setDialog({ type: "detach", account });
                                  }}
                                >
                                  <Icon name="swap" />
                                  <span>退出并保留授权</span>
                                </button>
                              )}
                              {!account.isActive && (
                                <button
                                  className="danger"
                                  onClick={() => {
                                    setOpenMenu(null);
                                    setDialog({ type: "delete", account });
                                  }}
                                >
                                  <Icon name="remove" />
                                  <span>删除账号</span>
                                </button>
                              )}
                            </div>
                          )}
                        </div>
                      </div>
                    </div>
                    {account.vaultIssue && (
                      <div className="account-error">
                        <span>{account.vaultIssue}</span>
                        <button disabled={operationBusy} onClick={() => void retryRecovery()}>检查并恢复</button>
                      </div>
                    )}
                    {account.identityPending && (
                      <div className="account-error">
                        旧账号身份待核验，原加密副本已保留。请通过“添加账号”重新登录，或导入当前账号。
                      </div>
                    )}
                    {usage.error && !account.vaultIssue && (
                      <div className="account-error">
                        <span title={usage.error.message}>
                          {usage.snapshot
                            ? `${errorLabel(usage.error)}，正在显示上次成功数据`
                            : errorLabel(usage.error)}
                          ：{usage.error.message}
                        </span>
                        <button
                          onClick={() =>
                            usage.error?.needsRecovery
                              ? void retryRecovery()
                              : usage.error?.reauthRequired
                                ? void reauthorizeAccount(account)
                                : void refreshAccount(account)
                          }
                          disabled={
                            state === "loading" ||
                            refreshingVault ||
                            blocked ||
                            (!usage.error.needsRecovery && usage.error.reauthRequired && !runtime?.canLogin)
                          }
                        >
                          {usage.error.needsRecovery ? "检查并恢复" : usage.error.reauthRequired ? "重新授权" : "重试"}
                        </button>
                      </div>
                    )}
                    <Quotas snapshot={usage.snapshot} now={now} loading={usage.state === "loading"} />
                  </article>
                );
              })}
            </div>
          )}
        </section>

        <footer className="app-footer">
          <button className="text-action scheduler" onClick={() => setPanel("settings")}>
            <Icon name="clock" size={14} />
            {autoRefreshMinutes ? "每 " + autoRefreshMinutes + " 分钟刷新额度" : "额度自动刷新已关闭"} · 额度提醒
            {alerts ? "已开启" : "已关闭"}
          </button>
          <span>{runtime ? runtime.source + " · " + runtime.codexVersion : "关闭窗口后驻留系统托盘"}</span>
        </footer>
      </div>
      {panel === "settings" && (
        <Settings
          updates={updates}
          org={org}
          theme={theme}
          setTheme={chooseTheme}
          interval={autoRefreshMinutes}
          setInterval={setAutoRefreshMinutes}
          autoSubscriptions={autoSubscriptions}
          setAutoSubscriptions={setAutoSubscriptions}
          alerts={alerts}
          setAlerts={saveAlerts}
          close={closePanel}
        />
      )}
      {panel === "trends" && (
        <Trends
          org={org}
          accounts={sortedAccounts}
          now={now}
          close={closePanel}
          settings={() => setPanel("settings")}
        />
      )}
      {panel && (panel === "manage" || typeof panel === "object") && (
        <GroupPanel org={org} account={panel === "manage" ? null : panel} close={closePanel} />
      )}
      {showDiagnostics && <Diagnostics live={live} onClose={() => setShowDiagnostics(false)} />}
      {updates.dialog && (
        <UpdateDialog offer={updates.dialog} reminders={!!updates.auto && !updates.skipped}
          close={updates.close} setUpdating={setUpdating} />
      )}
      {dialog && (
        <ConfirmDialog
          identity={identityHint(dialog.account, savedAccounts, savedUsage[dialog.account.id])}
          damaged={access?.mode === "damaged"}
          onOffline={(offline) => dialog.type === "switch" && setDialog({ ...dialog, offline })}
          dialog={dialog}
          renameValue={renameValue}
          busy={switchingAccount !== null || managingAccount !== null}
          onRenameValue={setRenameValue}
          onCancel={() => {
            if (!switchingAccount && !managingAccount) setDialog(null);
          }}
          onConfirm={confirmDialog}
        />
      )}
      {restartDialog && (
        <div className="dialog-backdrop">
          <section className="dialog-panel" role="dialog" aria-modal="true" aria-labelledby="restart-title">
            <h2 id="restart-title">{restartPrompt?.title ?? "重新启动 Codex？"}</h2>
            <p>{restartPrompt?.message ?? `${EXIT_INSTRUCTIONS}将请求 Codex 正常退出后重启，当前登录保持不变。`}</p>
            {restartPrompt ? (
              <ExitActions
                key={restartPrompt.title}
                busy={restarting}
                forceLabel={restartPrompt.canForce ? "强制关闭并重启" : undefined}
                onCancel={() => setRestartDialog(false)}
                onConfirm={executeRestart}
              />
            ) : (
              <div className="dialog-actions">
                <button className="button ghost" disabled={restarting} onClick={() => setRestartDialog(false)}>
                  取消
                </button>
                <button className="button primary" disabled={restarting} onClick={() => void executeRestart(false)}>
                  {restarting ? "正在重启…" : "确认重启"}
                </button>
              </div>
            )}
          </section>
        </div>
      )}
    </main>
  );
}
