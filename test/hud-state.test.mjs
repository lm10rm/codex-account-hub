import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import ts from "typescript";

function moduleUrl(source) {
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
  });
  return "data:text/javascript;base64," + Buffer.from(outputText).toString("base64");
}
const dashboard = await readFile(new URL("../src/dashboard-state.ts", import.meta.url), "utf8");
const source = await readFile(new URL("../src/hud-state.ts", import.meta.url), "utf8");
const { hudSummary, DEFAULT_HUD_SETTINGS } = await import(moduleUrl(source.replace("./dashboard-state", moduleUrl(dashboard))));

const primary = { remainingPercent: 68, usedPercent: 32, resetsAt: 800, windowDurationMins: 300 };
const secondary = { remainingPercent: 42, usedPercent: 58, resetsAt: 9000, windowDurationMins: 10080 };
const snapshot = {
  accountId: "opaque-id", capturedAt: 100, primary, secondary,
  account: { displayEmail: "private@example.test", email: "p***@example.test", workspaceName: "internal" },
};
const base = {
  theme: "dark", now: 110_000, currentId: snapshot.accountId, snapshot,
  active: { id: snapshot.accountId, label: snapshot.account.displayEmail, email: snapshot.account.email },
};
const summary = (overrides) => hudSummary({ ...base, ...overrides });

test("HUD defaults to a private ball and never inherits the dashboard eye toggle", () => {
  assert.deepEqual(DEFAULT_HUD_SETTINGS, {
    enabled: true, style: "ball", opacity: 90, alwaysOnTop: true, snap: true, rememberPosition: true,
  });
  assert.deepEqual(summary(), {
    theme: "dark", status: "ready", label: "p***@example.test", capturedAt: 100, canRefresh: true,
    windows: [
      { remainingPercent: 68, resetsAt: 800, windowDurationMins: 300 },
      { remainingPercent: 42, resetsAt: 9000, windowDurationMins: 10080 },
    ],
  });
  assert.equal(summary({ active: { ...base.active, alias: "工作号" } }).label, "工作号");
  assert.equal(summary({ active: { ...base.active, alias: snapshot.account.displayEmail } }).label, "p***@example.test");
  assert.equal(summary({ active: null }).label, "p***@example.test");
});

test("clears identity and quota while switching, on logout or when snapshots disagree", () => {
  for (const [input, status] of [
    [{ switching: true }, "switching"], [{ currentId: null }, "signedOut"],
    [{ currentId: "other" }, "pending"],
  ]) {
    const result = summary(input);
    assert.equal(result.status, status);
    assert.deepEqual(result.windows, []);
    assert.equal(result.capturedAt, null);
    assert.doesNotMatch(result.label, /example/);
  }
  assert.equal(summary({ switching: true }).canRefresh, false);
});

test("expired and model-only windows do not supply a fabricated ordinary balance", () => {
  const expired = summary({ now: 800_000 });
  assert.equal(expired.windows[0].remainingPercent, null);
  assert.equal(expired.windows[1].remainingPercent, 42);
  assert.equal(primary.remainingPercent, 68);
  const model = { id: "extra", primary };
  const missing = summary({ snapshot: { ...snapshot, groups: [model] } });
  assert.equal(missing.status, "pending");
  assert.deepEqual(missing.windows, []);
  const weekly = summary({ snapshot: { ...snapshot, groups: [model, { id: "codex", secondary }] } });
  assert.equal(weekly.windows.length, 1);
  assert.equal(weekly.windows[0].windowDurationMins, 10080);
  assert.equal(summary({ now: 800_000, snapshot: { ...snapshot, secondary: null } }).status, "pending");
});

test("distinguishes limits, cached failures, stale data, loading and non-refreshable states", () => {
  const restricted = { ...snapshot, ordinaryUsageAllowed: false };
  assert.equal(summary({ snapshot: restricted }).status, "blocked");
  assert.equal(summary({ snapshot: restricted, cached: true }).status, "cached");
  assert.equal(summary({ error: true }).status, "cached");
  assert.equal(summary({ error: true, snapshot: null }).status, "error");
  assert.equal(summary({ now: 1_900_000, cached: true }).status, "stale");
  assert.equal(summary({ unavailable: true }).status, "unavailable");
  assert.equal(summary({ loading: true }).status, "loading");
  for (const key of ["busy", "loading", "unavailable"]) assert.equal(summary({ [key]: true }).canRefresh, false);
});
