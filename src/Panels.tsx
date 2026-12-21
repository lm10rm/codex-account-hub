import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { Organizer } from "./useOrganizer";
import type { SavedAccount } from "./types";
import type { AutoRefreshMinutes } from "./dashboard-state";
import { Icon } from "./Icon";
import { Updates } from "./Updates";
import type { UpdateControls } from "./useUpdates";
import { LoginSettings } from "./LoginFlow";
import { HudSettings } from "./HudSettings";

type Close = { close: () => void };
export function Panel({ title, children, close }: { title: string; children: ReactNode } & Close) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = ref.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return (
    <dialog className="dialog-panel hub-panel" ref={ref} aria-label={title} onCancel={close}>
      <header>
        <h2>{title}</h2>
        <button className="icon-button" aria-label="关闭" onClick={close}>
          <Icon name="close" />
        </button>
      </header>
      {children}
    </dialog>
  );
}

export function GroupPanel({ org, close, account }: { org: Organizer; account: SavedAccount | null } & Close) {
  const old = account ? org.groups[account.id] || "" : org.group || "";
  const [value, setValue] = useState(old);
  const name = value.trim();
  const exists = org.names.includes(name) && old !== name;
  const invalid = name === "未分组" || (!account && exists);
  return (
    <Panel title={account ? "设置分组" : "管理分组"} close={close}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (invalid || old === name) return;
          if (account) org.assign(account.id, name);
          else org.rename(old, name);
          close();
        }}
      >
        <label className="dialog-field">
          {account ? account.label + " 所在分组" : "分组名称"}
          <input
            autoFocus
            placeholder="输入分组名称"
            maxLength={24}
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
        </label>
        {account && (
          <div className="choices">
            {["", ...org.names].map((g) => (
              <button type="button" key={g} aria-pressed={name === g} onClick={() => setValue(g)}>
                {g || "未分组"}
              </button>
            ))}
          </div>
        )}
        <p>
          {invalid
            ? "名称已存在或被保留，请换一个名称。"
            : account
              ? "输入新名称即可创建分组。一个账号只能属于一个分组。"
              : name
                ? "修改名称会同步更新组内所有账号。"
                : "移除分组后，组内账号将归入未分组，账号和凭据会保留。"}
        </p>
        <div className="dialog-actions">
          {!account && name && (
            <button className="button ghost" type="button" onClick={() => setValue("")}>
              移除分组
            </button>
          )}
          <button type="button" className="button" onClick={close}>
            取消
          </button>
          <button className="button primary" disabled={invalid || name === old}>
            {!account && !name ? "确认移除" : "保存分组"}
          </button>
        </div>
      </form>
    </Panel>
  );
}

export function Settings({
  updates,
  org,
  theme,
  setTheme,
  interval,
  setInterval,
  autoSubscriptions,
  setAutoSubscriptions,
  alerts,
  setAlerts,
  close,
}: {
  updates: UpdateControls;
  org: Organizer;
  theme: "light" | "dark";
  setTheme: (v: "light" | "dark") => void;
  interval: AutoRefreshMinutes;
  setInterval: (v: AutoRefreshMinutes) => void;
  autoSubscriptions: boolean;
  setAutoSubscriptions: (v: boolean) => void;
  alerts: boolean;
  setAlerts: (v: boolean) => void;
} & Close) {
  const [confirm, setConfirm] = useState(false);
  return (
    <Panel title="设置" close={close}>
      <label className="pref">
        外观
        <select value={theme} onChange={(e) => setTheme(e.target.value as typeof theme)}>
          <option value="light">浅色</option>
          <option value="dark">深色</option>
        </select>
      </label>
      <HudSettings />
      <label className="pref">
        额度自动刷新
        <select value={interval} onChange={(e) => setInterval(Number(e.target.value) as AutoRefreshMinutes)}>
          {[0, 10, 30, 60].map((v) => (
            <option key={v} value={v}>
              {v ? v + " 分钟" : "关闭"}
            </option>
          ))}
        </select>
      </label>
      <label className="pref">
        <span>
          自动查询订阅
          <small>每天向 ChatGPT 查询一次，截止日前后 24 小时内每 2 小时查询。关闭后仍可手动刷新。</small>
        </span>
        <input type="checkbox" checked={autoSubscriptions} onChange={(e) => setAutoSubscriptions(e.target.checked)} />
      </label>
      <label className="pref">
        <span>
          额度提醒<small>当前账号剩余 ≤ 10%、受限或恢复时发送 Windows 通知。</small>
        </span>
        <input type="checkbox" checked={alerts} onChange={(e) => setAlerts(e.target.checked)} />
      </label>
      <label className="pref">
        <span>
          记录额度历史<small>在本机保留 7 天的默认额度窗口快照。关闭后停止采样，已有记录到期移除。</small>
        </span>
        <input type="checkbox" checked={org.tracking} onChange={(e) => org.setTracking(e.target.checked)} />
      </label>
      <div className="pref">
        <span>{confirm ? "永久清空所有账号的额度历史？" : "本地额度历史"}</span>
        {confirm ? (
          <div className="choices">
            <button onClick={() => setConfirm(false)}>取消</button>
            <button
              onClick={() => {
                org.clear();
                setConfirm(false);
              }}
            >
              确认清空
            </button>
          </div>
        ) : (
          <button className="button" disabled={!Object.keys(org.history).length} onClick={() => setConfirm(true)}>
            清空历史
          </button>
        )}
      </div>
      <LoginSettings />
      <Updates updates={updates} />
      {org.writeError && <p role="alert">本地存储不可写，本次设置或历史变更可能未保存。</p>}
    </Panel>
  );
}

const stamp = (t: number) =>
  new Date(t * 1000).toLocaleString("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
function windowName(minutes: number | null, i: number) {
  if (!minutes) return i ? "次要窗口" : "主要窗口";
  if (minutes % 1440 === 0) return minutes / 1440 + " 天";
  if (minutes % 60 === 0) return minutes / 60 + " 小时";
  return minutes + " 分钟";
}
export function Trends({
  org,
  accounts,
  now,
  settings,
  close,
}: { org: Organizer; accounts: SavedAccount[]; now: number; settings: () => void } & Close) {
  const [id, setId] = useState(accounts[0]?.id || "");
  const [days, setDays] = useState(1);
  const [index, setIndex] = useState<number | null>(null);
  const start = now / 1000 - days * 86400;
  const points = (org.history[id] ?? []).filter((p) => p.at >= start);
  const selected = points[Math.min(index ?? points.length - 1, points.length - 1)];
  const left = points[0]?.at ?? start;
  const right = points.at(-1)?.at ?? now / 1000;
  const x = (t: number) => (right === left ? 279 : 38 + (482 * (t - left)) / (right - left));
  return (
    <Panel title="额度趋势" close={close}>
      <div className="chart-options">
        <select
          aria-label="选择账号"
          value={id}
          onChange={(e) => {
            setId(e.target.value);
            setIndex(null);
          }}
        >
          {!accounts.length && <option value="">暂无已保存账号</option>}
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.label} · {a.id.slice(-6)}
            </option>
          ))}
        </select>
        <div className="choices">
          {[1, 7].map((d) => (
            <button
              key={d}
              aria-pressed={days === d}
              onClick={() => {
                setDays(d);
                setIndex(null);
              }}
            >
              {d === 1 ? "24 小时" : "7 天"}
            </button>
          ))}
        </div>
      </div>
      {!org.tracking && (
        <p>
          历史记录已关闭。
          <button className="text-action" onClick={settings}>
            前往设置
          </button>
        </p>
      )}
      {selected ? (
        <>
          <div className="legend">
            {selected.values.map(
              (v, i) =>
                v != null && (
                  <span key={i}>
                    {windowName(selected.minutes[i], i)} 剩余 <b>{+v.toFixed(1)}%</b>
                  </span>
                ),
            )}
          </div>
          <svg viewBox="0 0 534 192" className="plot" role="img" aria-label="默认额度窗口剩余比例随时间变化">
            {[0, 25, 50, 75, 100].map((n) => (
              <g key={n}>
                <text x="0" y={166 - 1.5 * n}>
                  {n}%
                </text>
                <path d={"M38 " + (162 - 1.5 * n) + "H520"} stroke="var(--border)" />
              </g>
            ))}
            {[0, 1].map((i) => (
              <g key={i} fill={i ? "var(--secondary)" : "var(--accent)"}>
                {points.map((p, k) => {
                  const v = p.values[i],
                    prev = points[k - 1];
                  if (v == null) return null;
                  return (
                    <g key={p.at}>
                      {prev &&
                        prev.values[i] != null &&
                        prev.minutes[i] === p.minutes[i] &&
                        p.at - prev.at < 7200 && (
                          <line
                            x1={x(prev.at)}
                            y1={162 - 1.5 * prev.values[i]}
                            x2={x(p.at)}
                            y2={162 - 1.5 * v}
                            stroke={i ? "var(--secondary)" : "var(--accent)"}
                            strokeWidth="2"
                          />
                        )}
                      <circle cx={x(p.at)} cy={162 - 1.5 * v} r={selected === p ? 4 : 1.7}>
                        <title>{stamp(p.at) + " · " + v + "%"}</title>
                      </circle>
                    </g>
                  );
                })}
              </g>
            ))}
            {left === right ? (
              <text x="279" textAnchor="middle" y="185">
                {stamp(left)}
              </text>
            ) : (
              <>
                <text x="38" y="185">
                  {stamp(left)}
                </text>
                <text x="520" textAnchor="end" y="185">
                  {stamp(right)}
                </text>
              </>
            )}
          </svg>
          {points.length > 1 && (
            <input
              aria-label="浏览历史采样"
              type="range"
              min={0}
              max={points.length - 1}
              value={points.indexOf(selected)}
              onChange={(e) => setIndex(+e.target.value)}
            />
          )}
          <p>
            {stamp(selected.at)} · 共 {points.length} 次采样。
            {points.length === 1 ? "下一次采样后可对比变化。" : "重置会使剩余比例回升。"}
          </p>
        </>
      ) : (
        <div className="no-points">
          <Icon name="chart" size={36} />
          <h3>此时段暂无记录</h3>
          <p>开启记录后，成功刷新已保存账号的默认额度即可开始采样。</p>
        </div>
      )}
    </Panel>
  );
}
