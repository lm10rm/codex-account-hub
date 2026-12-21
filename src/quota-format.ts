export function formatWindow(minutes: number | null) {
  if (!minutes) return "窗口";
  if (minutes % 10_080 === 0) return `${minutes / 10_080} 周`;
  if (minutes % 1_440 === 0) return `${minutes / 1_440} 天`;
  if (minutes % 60 === 0) return `${minutes / 60} 小时`;
  return `${minutes} 分钟`;
}

export function formatExactTime(timestamp: number | null) {
  if (!timestamp) return "暂无重置时间";
  return new Intl.DateTimeFormat("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(new Date(timestamp * 1_000));
}

export function formatRelativeTime(timestamp: number | null, now: number) {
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

export function percentage(value:number) {
  if (value>0 && value<1) return "<1%";
  if (Math.round(value) === 10) {
    const rounded = Number(value.toFixed(1));
    return value > 10 && rounded === 10 ? ">10%" : rounded + "%";
  }
  return Math.round(value)+"%";
}
