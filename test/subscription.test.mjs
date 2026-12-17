import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import ts from "typescript";

const source = await readFile(new URL("../src/subscription.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { subscriptionView } = await import("data:text/javascript;base64," + Buffer.from(outputText).toString("base64"));

const now = Date.parse("2026-12-17T00:00:00Z");
const view = (seconds) => subscriptionView({ until: now / 1000 + seconds }, undefined, now);

test("automatic dates use their real instant, including Pacific DST and local date rollover", () => {
  const until = Date.parse("2026-12-18T03:49:17Z") / 1000;
  process.env.TZ = "America/Los_Angeles";
  assert.equal(subscriptionView({ until }, undefined, now).exact, "2026-12-17 19:49:17 UTC-08:00");
  const summer = Date.parse("2026-07-18T03:49:17Z") / 1000;
  assert.equal(subscriptionView({ until: summer }, undefined, now).exact, "2026-07-17 20:49:17 UTC-07:00");
  process.env.TZ = "Asia/Shanghai";
  assert.equal(subscriptionView({ until }, undefined, now).exact, "2026-12-18 11:49:17 UTC+08:00");
});

test("counts down to the actual second, without inferring cancellation or renewal", () => {
  assert.equal(view(4 * 86400).tone, "normal");
  assert.equal(view(3 * 86400).tone, "soon");
  assert.equal(view(86400).tone, "urgent");
  assert.equal(view(3600).remaining, "剩 1 小时");
  assert.equal(view(60).remaining, "剩 1 分钟");
  assert.equal(view(1).remaining, "不足 1 分钟");
  for (const delta of [0, -86400]) {
    assert.equal(view(delta).remaining, "待更新");
    assert.match(view(delta).label, /上次记录/);
  }
  for (const bad of [null, { until: "wrong" }, { until: 1e13 }, { until: 0 }, { resetsAt: 100 }])
    assert.equal(subscriptionView(bad, undefined, now).label, "订阅日期未提供");
});

test("a manual date overrides only the visible date and spans calendar days across DST", () => {
  process.env.TZ = "America/Los_Angeles";
  const start = Date.parse("2026-03-07T23:59:59-08:00");
  const automatic = { until: start / 1000, checkedAt: start / 1000 - 120 };
  const report = (date) => subscriptionView(automatic, date, start);
  assert.equal(report("2026-03-09").remaining, "剩 2 天");
  assert.equal(report("2026-03-07").remaining, "今天");
  assert.equal(report("2026-03-06").remaining, "待更新");
  assert.equal(report("2026-03-09").checked, "2026-03-07 23:57");
  assert.equal(report("2026-03-09").exact, report(undefined).exact);
});

const online = { accountId: "a".repeat(24), until: now / 1000 + 172800, checkedAt: now / 1000 - 60 };
const login = { until: now / 1000 - 86400, checkedAt: now / 1000 - 172800 };

test("manual entry > last successful online record > local login, without mixing the sources", () => {
  const report = (record, manual, failed) => subscriptionView(login, manual, now, record, failed);
  const live = report({ ...online, willRenew: false });
  assert.equal(live.source, "在线");
  assert.equal(live.status, "已关闭续费");
  assert.equal(live.remaining, "剩 2 天");
  assert.equal(live.localExact, report().exact);
  assert.notEqual(live.checked, live.localChecked);

  const cached = report(online, undefined, true);
  assert.equal(cached.source, "缓存");
  assert.equal(cached.exact, live.exact);
  assert.equal(cached.checked, live.checked);
  assert.equal(cached.status, "");
  assert.equal(report({ ...online, checkedAt: now / 1000 - 86400 }).source, "缓存");

  const manual = report({ ...online, willRenew: true }, "2030-01-16", true);
  assert.match(manual.label, /手动记录 2030-01-16/);
  assert.equal(manual.status, "");
  assert.equal(manual.exact, live.exact);
  assert.equal(manual.record.renewal, "自动续费");
  for (const partial of [undefined, { until: online.until }, { ...online, until: 0, willRenew: true }]) {
    const local = report(partial, undefined, true);
    assert.equal(local.source, "本地");
    assert.equal(local.status, "");
    assert.equal(local.remaining, "待更新");
  }
});

test("only an explicit, ongoing grace period changes the countdown", () => {
  const until = now / 1000;
  const graceUntil = until + 3600;
  const record = { ...online, until, graceUntil, willRenew: true, isDelinquent: true };
  const report = (ms) => subscriptionView(login, undefined, ms, record);
  assert.equal(report(now - 1).remaining, "不足 1 分钟");
  assert.equal(report(now - 1).record.inGrace, false);
  const grace = report(now);
  assert.match(grace.label, /宽限期至/);
  assert.equal(grace.exact, grace.record.grace);
  assert.notEqual(grace.exact, grace.record.period);
  assert.equal(grace.status, "付款待处理");
  assert.equal(grace.record.renewal, "自动续费");
  assert.equal(grace.remaining, "剩 1 小时");
  assert.equal(report(graceUntil * 1000 - 1).remaining, "不足 1 分钟");
  assert.equal(report(graceUntil * 1000).remaining, "待更新");
  for (const invalid of [undefined, null, 0, until - 1, until, 1e13]) {
    const result = subscriptionView(login, undefined, now, { ...record, graceUntil: invalid });
    assert.equal(result.record.grace, null);
    assert.equal(result.remaining, "待更新");
  }
});
