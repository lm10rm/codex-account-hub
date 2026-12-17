import { useState } from "react";
import { Icon } from "./Icon";
import { Panel } from "./Panels";
import { validSubscriptionDate } from "./organize";
import { subscriptionView } from "./subscription";
import type { OnlineSubscription, SavedAccount, Subscription } from "./types";

export function SubscriptionDate({
  account, automatic, manual, now, compact, onChange, online, loading, error, onRefresh, disabled,
}: {
  account: SavedAccount;
  automatic?: Subscription | null;
  online?: OnlineSubscription;
  loading: boolean;
  disabled: boolean;
  error?: string;
  onRefresh: () => void;
  manual?: string;
  now: number;
  compact: boolean;
  onChange: (date: string | null) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const matched = online?.accountId === account.id ? online : undefined;
  const view = subscriptionView(automatic, manual, now, matched, !!error);
  const { record } = view;
  const close = () => setDraft(null);
  const save = (value: string | null) => {
    onChange(value);
    close();
  };
  const changed = validSubscriptionDate(draft) && draft !== manual;
  const summary = [view.source, view.label, view.remaining, view.status].filter(Boolean).join(" · ");
  const hint = [
    summary,
    !manual && view.exact,
    !manual && view.checked && `上次检查于 ${view.checked}`,
    error && "在线刷新失败",
    "点击查看、刷新或手动校正",
  ].filter(Boolean).join("\n");
  return (
    <>
      <button
        className={`subscription-date ${view.tone}`}
        aria-haspopup="dialog"
        title={hint}
        aria-label={summary}
        onClick={() => setDraft(manual ?? "")}
      >
        <Icon name="calendar" size={13} />
        {!compact && view.source && <span className="subscription-source">{view.source}</span>}
        <span>{compact ? view.shortLabel : view.label}</span>
        {view.remaining && <strong>{view.remaining}</strong>}
        {!compact && view.status && (
          <span className={`subscription-state${record?.payment ? " attention" : ""}`}>{view.status}</span>
        )}
        {!compact && <Icon name="pencil" size={12} />}
      </button>
      {draft !== null && (
        <Panel title="订阅日期" close={close}>
          <div className="subscription-toolbar">
            <span className="subscription-account">{account.label} · {account.id.slice(-6)}</span>
            <button className="button secondary" type="button" disabled={disabled || loading} onClick={onRefresh}>
              <span className={loading ? "spin" : undefined}><Icon name="refresh" size={14} /></span>
              {loading ? "刷新中…" : "刷新订阅"}
            </button>
          </div>
          {error && !loading && (
            <p className="subscription-error" role="alert">
              在线刷新失败，{error}
            </p>
          )}
          <div className="subscription-record" aria-live="polite" aria-busy={loading}>
            <span>
              {record ? (record.cached ? "上次在线查询（缓存）" : "在线查询") : "本地登录记录"}
              {record?.inGrace ? " · 宽限期至" : " · 本期截止时间"}
              {view.outdated && " · 待更新"}
            </span>
            <strong>{view.exact ?? "暂未提供"}</strong>
            {record?.inGrace && <span>本期截止时间 {record.period}</span>}
            {!record?.inGrace && record?.grace && <span>宽限期截止时间 {record.grace}</span>}
            {record && (record.payment || record.renewal) && (
              <span>
                {record.payment && <b className="subscription-payment">{record.payment}</b>}
                {record.payment && record.renewal && " · "}
                {record.renewal}
              </span>
            )}
            {view.checked && <span>上次检查于 {view.checked}（本机时间）</span>}
          </div>
          {record && view.localExact && (
            <details className="subscription-local">
              <summary>对照本地登录记录</summary>
              <p>
                本期截止时间 {view.localExact}
                {view.localChecked && <><br />上次检查于 {view.localChecked}（本机时间）</>}
              </p>
            </details>
          )}
          <p>
            {view.outdated && "该时间已过，续订信息可能尚未同步。"}
            实际订阅状态和扣款日请以账单为准。
          </p>
          <form onSubmit={(event) => {
            event.preventDefault();
            if (changed) save(draft);
          }}>
            <label className="dialog-field">
              手动记录截止日期
              <input
                type="date"
                min="2000-01-01"
                max="9999-12-31"
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
              />
            </label>
            <p>手动日期仅保存在本机，保存后优先显示，可随时恢复自动读取。</p>
            <div className="dialog-actions">
              {manual && (
                <button type="button" className="button ghost" onClick={() => save(null)}>恢复自动读取</button>
              )}
              <button type="button" className="button" onClick={close}>取消</button>
              <button className="button primary" disabled={!changed}>保存日期</button>
            </div>
          </form>
        </Panel>
      )}
    </>
  );
}
