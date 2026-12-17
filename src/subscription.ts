import type { OnlineSubscription, Subscription } from "./types";

const day = 86_400_000;
const pad = (n: number) => String(n).padStart(2, "0");

function localDate(d: Date) {
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function localTime(d: Date) {
  return `${localDate(d)} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function exactTime(d: Date) {
  const offset = -d.getTimezoneOffset();
  const zone = pad(Math.floor(Math.abs(offset) / 60)) + ":" + pad(Math.abs(offset) % 60);
  return `${localTime(d)}:${pad(d.getSeconds())} UTC${offset < 0 ? "-" : "+"}${zone}`;
}

function timestamp(seconds?: number | null) {
  if (!seconds || !Number.isSafeInteger(seconds) || seconds < 1 || seconds > 253_402_300_799) return null;
  return new Date(seconds * 1000);
}

function countdown(ms: number) {
  if (ms >= day) return `剩 ${Math.floor(ms / day)} 天`;
  if (ms >= 3_600_000) return `剩 ${Math.floor(ms / 3_600_000)} 小时`;
  return ms >= 60_000 ? `剩 ${Math.floor(ms / 60_000)} 分钟` : "不足 1 分钟";
}

function onlineRecord(online: OnlineSubscription | undefined, now: number, failed: boolean) {
  const end = timestamp(online?.until);
  const checked = timestamp(online?.checkedAt);
  if (!online || !end || !checked) return null;

  // A grace deadline is a separate instant, not evidence the period has already ended.
  const grace = timestamp(online.graceUntil);
  const graceEnd = grace && grace > end ? grace : null;
  const inGrace = !!graceEnd && end.getTime() <= now && graceEnd.getTime() > now;
  const cached = failed || now - checked.getTime() >= day;
  return {
    deadline: inGrace ? graceEnd : end,
    period: exactTime(end),
    grace: graceEnd && exactTime(graceEnd),
    inGrace,
    cached,
    checked,
    renewal: online.willRenew === true ? "自动续费" : online.willRenew === false ? "已关闭续费" : "",
    payment: online.isDelinquent === true ? "付款待处理" : "",
  };
}

export function subscriptionView(
  automatic: Subscription | null | undefined,
  manual: string | undefined,
  now: number,
  online?: OnlineSubscription,
  failed = false,
) {
  const record = onlineRecord(online, now, failed);
  const localEnd = timestamp(automatic?.until);
  const localCheck = timestamp(automatic?.checkedAt);
  const end = record?.deadline ?? localEnd;
  const checked = record?.checked ?? localCheck;
  const outdated = !!end && end.getTime() <= now;
  const detail = {
    record,
    localExact: localEnd && exactTime(localEnd),
    localChecked: localEnd && localCheck && localTime(localCheck),
    exact: end && exactTime(end),
    checked: end && checked && localTime(checked),
    outdated,
    source: manual || !end ? "" : record ? (record.cached ? "缓存" : "在线") : "本地",
    status: manual || !record || outdated ? "" : record.payment || record.renewal,
  };
  let left: number;
  let label: string;
  let shortLabel: string;
  if (manual) {
    // Compare calendar days rather than elapsed hours across a DST transition.
    left = Date.parse(manual) - Date.parse(localDate(new Date(now)));
    label = `订阅 · 手动记录 ${manual}`;
    shortLabel = `手动 ${manual.slice(5)}`;
  } else if (end) {
    left = end.getTime() - now;
    const title = record?.inGrace ? "宽限期至" : outdated ? "订阅上次记录" : "订阅有效至";
    label = `${title} ${localTime(end)}`;
    const short = record?.inGrace && !record.cached ? "宽限" : detail.source;
    shortLabel = `${short} ${localDate(end).slice(5)}`;
  } else {
    return { ...detail, label: "订阅日期未提供", shortLabel: "订阅日期未提供", remaining: "", tone: "unknown" };
  }
  const past = manual ? left < 0 : detail.outdated;
  const remaining = past ? "待更新" : manual && left === 0 ? "今天" : countdown(left);
  const attention = !manual && (record?.inGrace || record?.payment);
  const tone = past ? "unknown" : left <= day ? "urgent" : attention || left <= 3 * day ? "soon" : "normal";
  return { ...detail, label, shortLabel, remaining, tone };
}
