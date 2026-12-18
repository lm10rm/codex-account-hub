import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Icon } from "./Icon";
import type { LoginProgress } from "./types";
import "./login-flow.css";

type LoginOptions = {
  environment: "temp" | "default";
  browser: "auto" | "edge" | "chrome";
  autoClose: boolean;
  detectChanges: boolean;
};

const optionsKey = "codex-hub.login-options.v1";

export function loginOptions(): LoginOptions {
  let stored: Partial<LoginOptions> = {};
  try {
    stored = JSON.parse(localStorage.getItem(optionsKey) ?? "{}") ?? {};
  } catch {
    // A missing or unreadable preference must never opt into the regular profile.
  }
  return {
    environment: stored.environment === "default" ? "default" : "temp",
    browser: stored.browser === "edge" || stored.browser === "chrome" ? stored.browser : "auto",
    autoClose: stored.autoClose !== false,
    detectChanges: stored.detectChanges !== false,
  };
}

function LoginEnvironment({
  options,
  change,
  disabled,
}: {
  options: LoginOptions;
  change: (next: LoginOptions) => void;
  disabled?: boolean;
}) {
  return (
    <div className="login-environment">
      <label>
        登录环境
        <select
          aria-label="登录环境"
          disabled={disabled}
          value={options.environment}
          onChange={(e) => change({ ...options, environment: e.target.value as LoginOptions["environment"] })}
        >
          <option value="temp">独立临时配置（推荐）</option>
          <option value="default">普通浏览器窗口</option>
        </select>
      </label>
      <label>
        登录浏览器
        <select
          aria-label="登录浏览器"
          disabled={disabled || options.environment === "default"}
          value={options.environment === "default" ? "default" : options.browser}
          onChange={(e) => change({ ...options, browser: e.target.value as LoginOptions["browser"] })}
        >
          {options.environment === "default" ? (
            <option value="default">系统默认浏览器</option>
          ) : (
            <>
              <option value="auto">自动选择</option>
              <option value="chrome">Google Chrome</option>
              <option value="edge">Microsoft Edge</option>
            </>
          )}
        </select>
      </label>
      <small>
        {options.environment === "temp"
          ? "每次登录使用独立的临时浏览器配置，不沿用日常浏览器的登录状态。"
          : "普通窗口会沿用已有登录状态，请在授权前核对账号。"}
      </small>
    </div>
  );
}

type LoginRequest = {
  command: string;
  args: Record<string, unknown>;
  targetLabel?: string;
  resolve: (result: unknown) => void;
  reject: (reason: unknown) => void;
};

export function useLoginFlow() {
  const [request, setRequest] = useState<LoginRequest | null>(null);
  const active = useRef(false);
  const runLogin = useCallback(<T,>(command: string, args: Record<string, unknown>, targetLabel?: string) => {
    if (active.current) return Promise.reject<T>(new Error("已有登录正在进行"));
    active.current = true;
    return new Promise<T>((resolve, reject) => {
      setRequest({ command, args, targetLabel, resolve: (result) => resolve(result as T), reject });
    }).finally(() => {
      active.current = false;
      setRequest(null);
    });
  }, []);
  return { runLogin, loginDialog: request && <LoginDialog request={request} /> };
}

function LoginDialog({ request }: { request: LoginRequest }) {
  const [options, setOptions] = useState(loginOptions);
  const [attempt, setAttempt] = useState(0);
  return (
    <LoginAttempt
      key={attempt}
      request={request}
      options={options}
      change={setOptions}
      retry={() => setAttempt(attempt + 1)}
    />
  );
}

const phaseText = {
  starting: "正在准备登录…",
  queued: "正在等待当前操作结束…",
  waiting: "正在生成登录链接…",
  ready: "请在官方页面完成登录。",
  verifying: "正在验证登录账号…",
  saving: "正在安全保存账号，请稍候…",
  cancelling: "正在取消登录并清理临时认证…",
};

function errorText(reason: unknown) {
  if (reason && typeof reason === "object" && "message" in reason) return String(reason.message);
  return String(reason);
}

function useSecondsLeft(ready: boolean) {
  const [seconds, setSeconds] = useState(600);
  useEffect(() => {
    if (!ready) return;
    const deadline = Date.now() + 600_000;
    const timer = window.setInterval(() => setSeconds(Math.max(0, Math.ceil((deadline - Date.now()) / 1000))), 1000);
    return () => window.clearInterval(timer);
  }, [ready]);
  return seconds;
}

function LoginAttempt({
  request,
  options,
  change,
  retry,
}: {
  request: LoginRequest;
  options: LoginOptions;
  change: (next: LoginOptions) => void;
  retry: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [requestId] = useState(() => crypto.randomUUID());
  const [phase, setPhase] = useState<LoginProgress["phase"]>("starting");
  const [failure, setFailure] = useState<{ reason: unknown } | null>(null);
  const [pending, setPending] = useState(false);
  const [notice, setNotice] = useState("");
  const [actionError, setActionError] = useState("");
  const { autoClose } = options;

  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);

  useEffect(() => {
    let disposed = false;
    const subscription = listen<LoginProgress>("login-progress", ({ payload }) => {
      if (!disposed && payload.requestId === requestId) setPhase(payload.phase);
    });
    async function start() {
      try {
        await subscription;
        if (disposed) return;
        const result = await invoke(request.command, { ...request.args, requestId, autoClose });
        if (!disposed) request.resolve(result);
      } catch (reason) {
        if (disposed) return;
        if (errorText(reason) === "登录已取消" || errorText(reason).includes("检查并恢复")) request.reject(reason);
        else setFailure({ reason });
      }
    }
    void start();
    return () => {
      disposed = true;
      void subscription.then((unlisten) => unlisten(), () => {});
    };
  }, [request, requestId, autoClose]);

  const ready = !failure && phase === "ready";
  const seconds = useSecondsLeft(ready);
  const canUseLink = ready && !pending && seconds > 0;
  const canCancel = !!failure || !["starting", "saving", "cancelling"].includes(phase);
  async function act(action: "open" | "copy" | "cancel") {
    if (failure) return request.reject(failure.reason);
    setPending(true);
    setNotice("");
    setActionError("");
    try {
      if (action === "cancel") {
        const cancelled = await invoke<boolean>("cancel_login", { requestId });
        if (cancelled) setPhase("cancelling");
      } else if (action === "copy") {
        await invoke("copy_login_url", { requestId });
        setNotice("登录链接已复制。请在本机浏览器中打开，勿分享给他人。");
      } else {
        const browser = options.environment === "temp" ? options.browser : "default";
        await invoke("open_login_browser", { requestId, browser });
        setNotice("已打开浏览器，登录完成后可返回此处。");
      }
    } catch (reason) {
      setActionError(errorText(reason));
    } finally {
      setPending(false);
    }
  }

  return (
    <dialog
      className="dialog-panel hub-panel login-status"
      ref={dialog}
      aria-labelledby="login-title"
      onCancel={(event) => {
        event.preventDefault();
        if (canCancel && !pending) void act("cancel");
      }}
    >
      <header>
        <span className="dialog-icon"><Icon name="shield" size={21} /></span>
        <div>
          <h2 id="login-title">{request.command === "reauthorize_account" ? "重新授权" : "添加账号"}</h2>
          {request.targetLabel && <p>{request.targetLabel}</p>}
        </div>
      </header>
      <LoginEnvironment options={options} change={change} disabled={pending || (!failure && !ready)} />
      {failure ? (
        <p role="alert" className="login-error">{errorText(failure.reason)}</p>
      ) : (
        <div className="login-progress">
          <span role="status">{ready && notice ? notice : phaseText[phase]}</span>
          {ready && (
            <span className="login-countdown" role="timer" aria-label="登录链接剩余时间">
              <Icon name="clock" size={14} />
              {String(Math.floor(seconds / 60)).padStart(2, "0")}:{String(seconds % 60).padStart(2, "0")}
            </span>
          )}
        </div>
      )}
      {!failure && actionError && <p role="alert" className="login-error">{actionError}</p>}
      <p>在 Codex 中退出登录可能撤销已保存的授权。切换账号时请直接使用管理器。</p>
      <div className="login-actions">
        <button className="button ghost login-cancel" disabled={!canCancel || pending} onClick={() => void act("cancel")}>
          取消登录
        </button>
        {failure ? (
          <button className="button primary" onClick={retry}><Icon name="refresh" />重新生成链接</button>
        ) : (
          <>
            <button className="button" disabled={!canUseLink} onClick={() => void act("copy")}>
              复制登录链接
            </button>
            <button className="button primary" disabled={!canUseLink} onClick={() => void act("open")}>
              <Icon name="arrow" />在浏览器中登录
            </button>
          </>
        )}
      </div>
    </dialog>
  );
}

export function LoginSettings() {
  const [options, setOptions] = useState(loginOptions);
  const [failed, setFailed] = useState(false);
  function change(next: LoginOptions) {
    try {
      localStorage.setItem(optionsKey, JSON.stringify(next));
      setOptions(next);
      setFailed(false);
    } catch {
      setFailed(true);
    }
  }
  return (
    <>
      <details className="login-settings">
        <summary>账号与登录</summary>
        <LoginEnvironment options={options} change={change} />
        <label className="pref">
          <span>
            登录成功后自动关闭临时窗口
            <small>仅适用于管理器启动的独立窗口。取消或失败时仍会尝试关闭。</small>
          </span>
          <input
            type="checkbox"
            checked={options.autoClose}
            onChange={(e) => change({ ...options, autoClose: e.target.checked })}
          />
        </label>
        <label className="pref">
          <span>
            检测 Codex 登录变化
            <small>在本机检测 Codex 登录状态的变化。退出 Codex 账号可能撤销同一份授权。</small>
          </span>
          <input
            type="checkbox"
            checked={options.detectChanges}
            onChange={(e) => change({ ...options, detectChanges: e.target.checked })}
          />
        </label>
        {failed && <p role="alert" className="login-error">本地设置保存失败，请检查存储权限。</p>}
      </details>
      <LoginDiagnostics />
    </>
  );
}

type Report = {
  version: string;
  cli: string;
  events: { at: number; account: string | null; action: string; detail: string }[];
};

function LoginDiagnostics() {
  const [report, setReport] = useState<Report | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  async function run(action: "read" | "export" | "cleanup") {
    if (busy) return;
    setBusy(true);
    setMessage("");
    setError("");
    try {
      if (action === "read") {
        setReport(await invoke<Report>("get_diagnostics"));
      } else if (action === "export") {
        const path = await invoke<string>("export_diagnostics");
        setMessage("诊断报告已保存到 " + path);
      } else {
        const count = await invoke<number>("cleanup_login_browsers");
        setMessage(count ? `已清理 ${count} 个临时浏览器配置。` : "没有可清理的临时浏览器配置。");
      }
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  }
  return (
    <details className="login-settings" onToggle={(e) => { if (e.currentTarget.open) void run("read"); }}>
      <summary>诊断与维护</summary>
      <p>在本机保留最近 7 天的诊断记录，最多 500 条。导出的报告不含邮箱、登录链接或凭据。</p>
      <div className="login-actions">
        <button className="button" disabled={busy} onClick={() => void run("read")}>刷新记录</button>
        <button className="button" disabled={busy} onClick={() => void run("export")}>导出诊断</button>
        <button className="button" disabled={busy} onClick={() => void run("cleanup")}>清理临时浏览器</button>
      </div>
      <p role="status">{busy ? "正在处理…" : message}</p>
      {error && <p role="alert" className="login-error">{error}</p>}
      {report && (
        <>
          <p>管理器 {report.version} · Codex CLI {report.cli || "未检测到"}</p>
          {report.events.length === 0 ? <p>暂无诊断记录。</p> : (
            <ol className="login-events" aria-label="最近诊断记录" tabIndex={0}>
              {report.events.map((item, i) => (
                <li key={i}>
                  <time>{new Date(item.at * 1000).toLocaleString("zh-CN", { hour12: false })}</time>
                  <span>{item.action} {item.account}</span>
                  <small>{item.detail}</small>
                </li>
              ))}
            </ol>
          )}
        </>
      )}
    </details>
  );
}
