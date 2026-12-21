import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type MouseEvent, type PointerEvent } from "react";
import { Icon } from "./Icon";
import type { HudQuota, HudSettings, HudSummary } from "./hud-state";
import { formatExactTime, formatRelativeTime, formatWindow, percentage } from "./quota-format";
import "./hud.css";

interface HudState {
  settings: HudSettings;
  summary: HudSummary | null;
}

interface GuidePosition {
  above: boolean;
  right: boolean;
}

const waiting: HudSummary = {
  theme: "light", label: "Codex", status: "loading", windows: [], capturedAt: null, canRefresh: false,
};

const statusText = {
  ready: ["当前登录", ""],
  loading: ["正在刷新", "刷新中", "正在读取当前账号额度…"],
  signedOut: ["未登录", "未登录", "请先在 Codex 中登录"],
  unavailable: ["暂不可用", "不可用", "请打开管理器查看原因"],
  switching: ["正在切换", "切换中", "切换完成后将显示新账号的额度"],
  cached: ["缓存数据", "缓存"],
  stale: ["数据陈旧", "陈旧"],
  blocked: ["额度受限", "受限", "暂时无法使用常规额度"],
  pending: ["额度待同步", "待同步"],
  error: ["读取失败", "失败", "请重试或打开管理器查看原因"],
};

function updatedAt(at: number | null, now: number) {
  if (!at) return "尚未同步";
  const minutes = Math.floor((now - at * 1000) / 60000);
  if (minutes < 1) return "刚刚更新";
  if (minutes < 60) return `${minutes} 分钟前更新`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)} 小时前更新`;
  return formatExactTime(at) + " 更新";
}

function presentQuota(window: HudQuota, index: number, now: number) {
  const expired = window.resetsAt != null && window.resetsAt * 1000 <= now;
  const value = expired ? null : window.remainingPercent;
  const period = formatWindow(window.windowDurationMins);
  const tone = value == null ? "unknown" : value <= 10 ? "critical" : value <= 30 ? "low"
    : index === 0 ? "primary" : "secondary";
  return {
    period, value, tone,
    brief: period.replace(" 小时", "h").replace(" 分钟", "m").replace(" ", ""),
    text: value == null ? "—" : percentage(value),
    amount: Math.max(0, Math.min(100, value ?? 0)) + "%",
    reset: expired ? "重置时间已过，待同步" : formatRelativeTime(window.resetsAt, now),
    date: formatExactTime(window.resetsAt),
  };
}

function Emblem() {
  return (
    <svg className="hud-emblem" viewBox="0 0 32 32" aria-hidden="true">
      <rect width="32" height="32" rx="8" fill="#12332d" />
      <path d="M22 10.5a8.3 8.3 0 1 0 .1 11.4" fill="none" stroke="#6de6c2" strokeWidth="3" strokeLinecap="round" />
      <circle cx="22.8" cy="21.7" r="1.9" fill="#76efc9" />
    </svg>
  );
}

export default function Hud() {
  const [settings, setSettings] = useState<HudSettings | null>(null);
  const [summary, setSummary] = useState<HudSummary>(waiting);
  const [now, setNow] = useState(Date.now);
  const [expanded, setExpanded] = useState(false);
  const [guide, setGuide] = useState<GuidePosition | null>(null);
  const [disableState, setDisableState] = useState<"idle" | "saving" | "failed">("idle");
  const [refreshFailed, setRefreshFailed] = useState(false);
  const clickTimer = useRef<number | undefined>(undefined);
  const menuOpen = useRef(false);
  const start = useRef<{ id: number; x: number; y: number; target: HTMLElement } | null>(null);
  const dragged = useRef(false);

  const collapse = useCallback(() => {
    window.clearTimeout(clickTimer.current);
    setExpanded(false);
    setGuide(null);
    setDisableState("idle");
  }, []);

  useEffect(() => {
    let disposed = false;
    const stops: UnlistenFn[] = [];
    let gotSettings = false;
    let gotSummary = false;
    function update(summary: HudSummary) {
      setRefreshFailed(false);
      setNow(Date.now());
      setSummary(summary);
    }
    async function subscribe<T>(event: string, handle: (payload: T) => void) {
      const stop = await listen<T>(event, ({ payload }) => {
        if (!disposed) handle(payload);
      });
      if (disposed) stop();
      else stops.push(stop);
    }
    async function connect() {
      // A push during bootstrap must win over an older initial snapshot.
      await Promise.all([
        subscribe<HudSettings>("hud-settings-changed", settings => {
          gotSettings = true;
          setSettings(settings);
        }),
        subscribe<HudSummary>("hud-summary", summary => {
          gotSummary = true;
          update(summary);
        }),
        subscribe<GuidePosition>("hud-guide", position => {
          window.clearTimeout(clickTimer.current);
          setExpanded(false);
          setGuide(position);
        }),
        subscribe("hud-disable-failed", () => setDisableState("failed")),
        subscribe("hud-collapse", collapse),
      ]);
      if (disposed) return;
      const initial = await invoke<HudState>("hud_init");
      if (disposed) return;
      if (!gotSettings) setSettings(initial.settings);
      if (!gotSummary && initial.summary) update(initial.summary);
    }
    void connect().catch(() => {
      if (!disposed && !gotSummary) setSummary({ ...waiting, status: "error" });
    });
    return () => {
      disposed = true;
      stops.forEach(stop => stop());
      window.clearTimeout(clickTimer.current);
    };
  }, [collapse]);

  const resize = useCallback((open: boolean) => {
    window.clearTimeout(clickTimer.current);
    setGuide(null);
    setDisableState("idle");
    setNow(Date.now());
    setExpanded(open);
    void invoke("hud_expand", { expanded: open }).catch(collapse);
  }, [collapse]);

  useEffect(() => {
    const tick = () => { if (!document.hidden) setNow(Date.now()); };
    const dismiss = () => {
      window.clearTimeout(clickTimer.current);
      if (expanded && !menuOpen.current) resize(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (guide && disableState !== "saving") resize(false);
      else dismiss();
    };
    // Only the local reset countdown changes here. Queries belong to the dashboard.
    const timer = window.setInterval(tick, 30_000);
    document.addEventListener("visibilitychange", tick);
    window.addEventListener("focus", tick);
    window.addEventListener("blur", dismiss);
    window.addEventListener("keydown", onKey);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", tick);
      window.removeEventListener("focus", tick);
      window.removeEventListener("blur", dismiss);
      window.removeEventListener("keydown", onKey);
    };
  }, [expanded, resize, guide, disableState]);

  function pointerDown(event: PointerEvent<HTMLElement>) {
    if (event.button !== 0 || !event.isPrimary) return;
    window.clearTimeout(clickTimer.current);
    if ((event.target as Element).closest(".hud-guide")) return;
    const target = (event.target as Element).closest("button") ?? event.currentTarget;
    if (target.classList.contains("hud-refresh")) return;
    dragged.current = false;
    start.current = { id: event.pointerId, x: event.clientX, y: event.clientY, target };
    target.setPointerCapture(event.pointerId);
  }

  function pointerMove(event: PointerEvent<HTMLElement>) {
    const down = start.current;
    if (!down || down.id !== event.pointerId || !(event.buttons & 1)) return;
    if (Math.hypot(event.clientX - down.x, event.clientY - down.y) < 4) return;
    start.current = null;
    dragged.current = true;
    down.target.releasePointerCapture(event.pointerId);
    void invoke("hud_drag").catch(() => undefined);
  }

  function toggle(event: MouseEvent<HTMLButtonElement>) {
    if (!event.detail) return resize(!expanded);
    if (dragged.current) return;
    // Keep the compact target under the pointer until a double click is ruled out.
    window.clearTimeout(clickTimer.current);
    if (event.detail === 1) clickTimer.current = window.setTimeout(() => resize(!expanded), 300);
  }

  function openMain(event: MouseEvent<HTMLElement>) {
    if (dragged.current || (event.target as Element).closest(".hud-refresh, .hud-guide")) return;
    window.clearTimeout(clickTimer.current);
    void invoke("hud_open_main").catch(() => undefined);
  }

  function menu(event: MouseEvent<HTMLElement>) {
    event.preventDefault();
    window.clearTimeout(clickTimer.current);
    if (menuOpen.current) return;
    menuOpen.current = true;
    void invoke("hud_menu").catch(() => undefined).finally(() => { menuOpen.current = false; });
  }

  function refresh() {
    setRefreshFailed(false);
    void invoke("hud_refresh").catch(() => setRefreshFailed(true));
  }

  function disableHud() {
    window.clearTimeout(clickTimer.current);
    setDisableState("saving");
    void invoke("hud_disable").then(collapse).catch(() => setDisableState("failed"));
  }

  // Avoid flashing a light ball before the native window supplies its style.
  if (!settings) return null;
  const quotas = summary.windows.map((item, i) => presentQuota(item, i, now));
  const lowest = quotas.filter(q => q.value != null).sort((a, b) => a.value! - b.value!)[0];
  const status = summary.status === "ready" && !lowest ? "pending" : summary.status;
  const [caption, short, emptyMessage] = statusText[status];
  const showNumbers = lowest && (status === "ready" || (status === "blocked" && lowest.value === 0));
  const loading = status === "loading";
  const saving = disableState === "saving";
  const surfaceStyle = { opacity: settings.opacity / 100 };
  const toggleProps = {
    "aria-label": expanded ? "收起额度详情" : "展开额度详情",
    "aria-expanded": expanded,
    "aria-description": [summary.label, caption, ...quotas.map(q => q.period + "剩余 " + q.text)].join("，"),
    onClick: toggle,
  };
  return (
    <main
      className="hud" data-theme={summary.theme} data-style={settings.style} data-status={status}
      data-guide={guide ? (guide.above ? "above" : "below") : undefined}
      data-align={guide ? (guide.right ? "right" : "left") : undefined}
      onPointerDown={pointerDown} onPointerMove={pointerMove}
      onPointerUp={() => { start.current = null; }} onPointerCancel={() => { start.current = null; }}
      onDoubleClick={openMain} onContextMenu={menu}
    >
      {expanded ? (
        <section className="hud-shell hud-detail" aria-label="当前账号额度" style={surfaceStyle}>
          <button className="hud-heading" {...toggleProps}>
            <Emblem />
            <strong className="hud-label" title={summary.label}>{summary.label}</strong>
            <span className="hud-status">{caption}</span>
            <span className="hud-chevron" />
          </button>
          <div className="hud-list">
            {quotas.map((quota, i) => (
              <div key={i} className="hud-quota" data-tone={quota.tone}>
                <span>{quota.period}剩余</span><b>{quota.text}</b>
                <span className="hud-track"><span style={{ width: quota.amount }} /></span>
                <small title={quota.date}>{quota.reset}</small>
              </div>
            ))}
            {!quotas.length && <span className="hud-empty">{emptyMessage ?? "暂无常规额度数据"}</span>}
          </div>
          <footer>
            <span aria-live="polite" title={summary.capturedAt ? formatExactTime(summary.capturedAt) : undefined}>
              {refreshFailed ? "刷新失败" : updatedAt(summary.capturedAt, now)}
            </span>
            <button className="hud-refresh" aria-label="刷新当前账号" disabled={!summary.canRefresh || loading} onClick={refresh}>
              <Icon name="refresh" size={14} />刷新
            </button>
          </footer>
        </section>
      ) : settings.style === "bar" ? (
        <button className="hud-shell hud-bar" style={surfaceStyle} {...toggleProps}>
          <Emblem />
          <strong className="hud-label" title={summary.label}>{summary.label}</strong>
          {showNumbers ? quotas.map((q, i) => (
            <span key={i} className="hud-pair" data-tone={q.tone}>
              <span>{q.brief}</span><b>{q.text}</b>
              <span className="hud-track"><span style={{ width: q.amount }} /></span>
            </span>
          )) : <span className="hud-status">{caption}</span>}
          <span className="hud-chevron" />
        </button>
      ) : (
        <button className="hud-shell hud-ball" style={surfaceStyle} {...toggleProps} data-tone={showNumbers ? lowest.tone : "unknown"}>
          <span className="hud-ring" style={{ background: `conic-gradient(currentColor ${showNumbers ? lowest.amount : "0%"}, var(--rail) 0)` }} />
          <span className="hud-face">
            <small>{showNumbers ? lowest.brief : "Codex"}</small>
            <b>{showNumbers ? lowest.text : short}</b>
          </span>
        </button>
      )}
      {guide && (
        <section className="hud-shell hud-guide" aria-label="悬浮窗使用提示">
          <header>
            <Emblem />
            <strong>桌面悬浮窗已开启</strong>
            <button aria-label="关闭引导" disabled={saving} onClick={() => resize(false)}>
              <Icon name="close" size={16} />
            </button>
          </header>
          <dl>
            <dt>单击</dt><dd>查看额度详情</dd>
            <dt>双击</dt><dd>返回管理器</dd>
            <dt>按住拖动</dt><dd>移动悬浮窗</dd>
          </dl>
          {disableState === "failed"
            ? <p role="alert">未能保存，请重试。</p>
            : <p>可在「设置 → 悬浮窗」中关闭</p>}
          <footer>
            <button disabled={saving} onClick={disableHud}>{saving ? "正在关闭…" : "关闭悬浮窗"}</button>
            <button disabled={saving} onClick={() => resize(false)}>知道了</button>
          </footer>
        </section>
      )}
    </main>
  );
}
