import type { LimitGroup, LimitWindow, UsageSnapshot } from "./types";
import { ordinaryGroup, ordinaryWindows } from "./dashboard-state";
import { formatWindow, formatExactTime, formatRelativeTime, percentage } from "./quota-format";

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
