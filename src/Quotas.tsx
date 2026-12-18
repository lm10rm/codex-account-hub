import type { LimitGroup, LimitWindow, UsageSnapshot } from "./types";
import { ordinaryGroup, ordinaryWindows } from "./dashboard-state";

function formatWindow(minutes: number | null) {
  if (!minutes) return "窗口";
  if (minutes % 10_080 === 0) return `${minutes / 10_080} 周`;
  if (minutes % 1_440 === 0) return `${minutes / 1_440} 天`;
  if (minutes % 60 === 0) return `${minutes / 60} 小时`;
  return `${minutes} 分钟`;
}

function formatExactTime(timestamp: number | null) {
  if (!timestamp) return "暂无重置时间";
  return new Intl.DateTimeFormat("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(new Date(timestamp * 1_000));
}

function formatRelativeTime(timestamp: number | null, now: number) {
  if (!timestamp) return "等待重置时间";
  const minutes = Math.max(0, Math.ceil((timestamp * 1_000 - now) / 60_000));
  if (minutes === 0) return "重置时间已过，待同步";
  if (minutes < 60) return `${minutes} 分钟后重置`;
  if (minutes < 1_440) {
    const hours = Math.floor(minutes / 60);
    const rest = minutes % 60;
    return rest ? `${hours} 小时 ${rest} 分后重置` : `${hours} 小时后重置`;
  }
  const days = Math.floor(minutes / 1_440);
  const hours = Math.floor((minutes % 1_440) / 60);
  return hours ? `${days} 天 ${hours} 小时后重置` : `${days} 天后重置`;
}

function QuotaBlock({ window, tone, now }: { window: LimitWindow | null; tone: "primary" | "secondary"; now: number }) {
  const remaining = window?.remainingPercent ?? null;
  const width = remaining === null ? 0 : Math.min(100, Math.max(0, remaining));
  const severity = remaining !== null && remaining <= 10 ? "critical" : remaining !== null && remaining <= 30 ? "low" : "";
  return (
    <section className={`quota-block ${severity}`}>
      <div className="quota-heading">
        <span>{formatWindow(window?.windowDurationMins ?? null)}剩余</span>
        <strong>{remaining === null ? "—" : percentage(remaining)}</strong>
      </div>
      <div className={remaining === 0 ? "quota-track empty" : "quota-track"} aria-label={`剩余额度 ${remaining ?? "未知"}%`}>
        <div className={`quota-fill ${tone}`} style={{ width: `${width}%` }} />
      </div>
      <div className="quota-time">
        <span>{formatRelativeTime(window?.resetsAt ?? null, now)}</span>
        <small>{formatExactTime(window?.resetsAt ?? null)}</small>
      </div>
    </section>
  );
}

function percentage(value:number) {
  if (value>0 && value<1) return "<1%";
  if (Math.round(value) === 10) {
    const rounded = Number(value.toFixed(1));
    return value > 10 && rounded === 10 ? ">10%" : rounded + "%";
  }
  return Math.round(value)+"%";
}

const reasons:Record<string,string> = {
  rate_limit_reached: "已达到使用上限",
  workspace_owner_credits_depleted: "工作区点数已用尽",
  workspace_member_credits_depleted: "成员点数已用尽",
  workspace_owner_usage_limit_reached: "工作区已达到使用上限",
  workspace_member_usage_limit_reached: "成员已达到使用上限",
};

function groupTitle(g:LimitGroup) {
  return g.name || (g.id === "codex" ? "Codex" : g.id);
}

function limitMessage(group: LimitGroup, main?: UsageSnapshot) {
  const { reason, primary, secondary, spendControlReached } = group;
  if (group.id === "codex" && (!reason || reason === "rate_limit_reached")) {
    // A zero window already shows which quota ran out and when it resets.
    if (primary?.remainingPercent === 0 || secondary?.remainingPercent === 0 || spendControlReached) return null;
    return reason || main?.ordinaryUsageAllowed === false ? "额度受限" : null;
  }
  if (!reason) return null;
  return Object.hasOwn(reasons, reason) ? reasons[reason] : "额度受限";
}

function Group({group,now,main}:{group:LimitGroup;now:number;main?:UsageSnapshot}) {
  const {primary,secondary,model,spendControlReached}=group;
  const title = groupTitle(group);
  const showTitle = group.id !== "codex" || title.toLowerCase() !== "codex" || !!model;
  const message = limitMessage(group, main);
  const single = !primary || !secondary;
  const credits = main?.resetCreditsAvailable;
  const lastCheck = main?.resetCreditsCheckedAt;
  const creditNote = lastCheck ? "上次查询 " + formatExactTime(lastCheck)
    : main?.resetCreditsSkipped ? "本次未查" : credits == null ? "未提供" : "当前可用";
  return <div className="quota-group">
    {(showTitle || message || spendControlReached) &&
      <div className="group-title">
        {showTitle && <strong>{title}</strong>}
        {model && model!==title && <span className="model-name">{model}</span>}
        {message && <span className="quota-reason">{message}</span>}
        {spendControlReached && <span className="quota-reason">已达到支出上限</span>}
      </div>}
    <div className={"quota-grid"+(single?" single":"")+(main?"":" extra")}>
      {primary && <QuotaBlock window={primary} tone="primary" now={now}/>}
      {secondary && <QuotaBlock window={secondary} tone="secondary" now={now}/>}
      {!primary && !secondary && <div className="quota-unavailable">
        {group.unlimited ? "点数不限 · " : group.hasCredits != null ? (group.hasCredits ? "有可用点数 · " : "无可用点数 · ") : ""}
        未提供额度窗口
      </div>}
      {main && <div className="credits-block" title={creditNote}>
        <span>重置券</span><strong>{credits ?? "—"}</strong><small>{creditNote}</small>
        {main.resetCreditsSkipped && <span className="credit-source">{lastCheck ? "上次" : "未查"}</span>}
      </div>}
    </div>
  </div>;
}

export function Quotas({snapshot,now,loading}:{snapshot:UsageSnapshot|null;now:number;loading:boolean}) {
  if (!snapshot) return <div className="quota-unavailable">{loading?"正在读取额度…":"暂无额度数据"}</div>;
  const ordinary = ordinaryGroup(snapshot);
  const main = ordinary ?? snapshot.groups![0];
  const more = snapshot.groups?.filter((g) => g !== main) ?? [];
  return <>
    {!ordinary && <p className="quota-reason">
      {snapshot.ordinaryUsageAllowed === false ? "常规额度受限" : "未提供默认额度"}，以下为专属额度
    </p>}
    <Group group={main} main={snapshot} now={now} />
    {more.length>0 && <details className="more-limits">
      <summary><strong>其他额度 · {more.length}</strong><span>{more.map(g=>g.model || groupTitle(g)).join(" / ")}</span></summary>
      {more.map(group=><Group key={group.id} group={group} now={now} />)}
    </details>}
  </>;
}

export function traySummary(snapshot:UsageSnapshot|null, cached:boolean, now:number) {
  if (!snapshot) return "额度待同步";
  const parts=ordinaryWindows(snapshot, now).flatMap(w=>w?.remainingPercent!=null
    ? [formatWindow(w.windowDurationMins)+" "+percentage(w.remainingPercent)] : []);
  const status=snapshot.ordinaryUsageAllowed===false?"常规额度受限 · ":"";
  return (cached?"缓存 · ":"")+status+(parts.join(" / ") || "默认额度待同步");
}
