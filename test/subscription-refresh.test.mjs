import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const source = await readFile(new URL("../src/subscription-refresh.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { finishSubscription, mergeSubscriptionCache, nextSubscription } = await import(
  "data:text/javascript;base64," + Buffer.from(outputText).toString("base64")
);

const now = Date.parse("2026-12-17T00:00:00Z");
const hour = 3_600_000;
const at = (hours) => (now + hours * hour) / 1000;
const account = { id: "a", planType: "free" };
const online = { accountId: "a", checkedAt: at(0), until: at(96) };
const only = (entry) => nextSubscription([account], { a: { loading: false, online: entry } }, now);

test("turning off automatic queries still allows an explicit refresh", () => {
  assert.equal(nextSubscription([account], {}, now, false), undefined);
  assert.equal(nextSubscription([account], { a: { loading: true } }, now, false), "a");
});

test("startup uses only matching subscription cache entries and queries new, verified accounts", () => {
  const accounts = [{ id: "pending", identityPending: true }, account, { id: "b" }];
  assert.equal(nextSubscription(accounts, {}, now), "a");
  const rows = mergeSubscriptionCache({}, { a: online, b: online });
  assert.deepEqual(rows, { a: { online, loading: false } });
  assert.equal(nextSubscription(accounts, rows, now), "b");
  assert.equal(only({ ...online, checkedAt: at(-23) }), undefined);
  assert.equal(only({ ...online, checkedAt: at(-24) }), "a");
});

test("the two-hour cadence follows both cutoff and grace boundaries, before and after expiry", () => {
  for (const deadline of [-24, -2, 0, 1, 24]) {
    for (const dates of [{ until: at(deadline) }, { until: at(-72), graceUntil: at(deadline) }]) {
      const data = { ...online, ...dates };
      assert.equal(only({ ...data, checkedAt: at(-1) }), undefined);
      assert.equal(only({ ...data, checkedAt: at(-2) }), "a");
    }
  }
  assert.equal(only({ ...online, checkedAt: at(-2), until: at(-25) }), undefined);
});

test("manual refresh takes priority and bypasses failure backoff without discarding cached data", () => {
  const pending = { online, loading: true };
  const rows = finishSubscription({ a: pending }, "a", pending, "网络暂不可用", now);
  assert.equal(rows.a.online, online);
  assert.equal(rows.a.error, "网络暂不可用");
  assert.equal(nextSubscription([account], rows, now + hour / 4 - 1), undefined);
  assert.equal(nextSubscription([account], rows, now + hour / 4), "a");
  const manual = { ...rows.a, loading: true };
  assert.equal(nextSubscription([{ id: "b" }, account], { a: manual }, now), "a");
  const updated = finishSubscription({ a: manual }, "a", manual, online, now);
  assert.equal(updated.a.error, undefined);
  assert.equal(updated.a.loading, false);
  assert.equal(nextSubscription([account], updated, now + hour), undefined);
});

test("in-flight cache reads and subscription queries cannot revive deleted or replaced accounts", () => {
  const pending = { online, loading: true };
  const removed = { a: undefined };
  assert.deepEqual(mergeSubscriptionCache(removed, { a: online }), removed);
  assert.equal(finishSubscription(removed, "a", pending, online, now), removed);
  const replaced = { a: { loading: true } };
  assert.equal(finishSubscription(replaced, "a", pending, online, now), replaced);
  const mismatch = finishSubscription({ a: pending }, "a", pending, { ...online, accountId: "b" }, now);
  assert.equal(mismatch.a.online, online);
  assert.match(mismatch.a.error, /账号不符/);
});
