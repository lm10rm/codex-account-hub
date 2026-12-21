import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const source = await readFile(new URL("../src/update-policy.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { AUTO_KEY, initialAutoCheck, readUpdateMemory, checked, checkDue, dismiss, retryLater, shouldRemind } =
  await import("data:text/javascript;base64," + Buffer.from(outputText).toString("base64"));

const now = Date.parse("2026-12-21T00:00:00Z");
const hour = 3_600_000;
const day = 24 * hour;
const initial = readUpdateMemory(null, "1.4.2");
const available = checked(initial, "1.4.3", now);
const restore = (value) => readUpdateMemory(JSON.stringify(value), "1.4.2");

test("auto checks default on only for new profiles, preserving opt-out across restarts", () => {
  const preference = (entries) => initialAutoCheck({ getItem: (key) => entries[key] ?? null });
  assert.equal(preference({}), true);
  for (const key of ["codex-account-hub-auto-refresh", "hub-subscription-auto", "hub-groups"]) {
    assert.equal(preference({ [key]: "0" }), null);
    assert.equal(preference({ [key]: "0", [AUTO_KEY]: "on" }), true);
  }
  assert.equal(preference({ [AUTO_KEY]: "off" }), false);
  assert.equal(preference({ [AUTO_KEY]: "invalid" }), false);
});

test("daily check time survives restart with or without an offer and resets after upgrade", () => {
  for (const result of [available, checked(initial, undefined, now)]) {
    const saved = restore(result);
    assert.equal(checkDue(saved, now + day - 1), false);
    assert.equal(checkDue(saved, now + day), true);
    assert.equal(saved.available, result.available);
    assert.equal(checkDue(saved, now - 2 * day), true);
  }
  const upgraded = readUpdateMemory(JSON.stringify(available), "1.4.3");
  assert.equal(upgraded.available, undefined);
  assert.equal(checkDue(upgraded, now), true);
});

test("snooze and skip are version specific, and manual checks do not undo a skip", () => {
  const later = restore(dismiss(available, "1.4.3", false, now + hour));
  assert.equal(shouldRemind(later, "1.4.3", now + day), false);
  assert.equal(shouldRemind(later, "1.4.3", now + hour + day), true);
  assert.equal(shouldRemind(later, "1.4.4", now + hour), true);
  const skipped = restore(dismiss(later, "1.4.3", true, now + hour));
  const manual = checked(skipped, "1.4.3", now + 2 * hour);
  assert.equal(shouldRemind(manual, "1.4.3", now + 30 * day), false);
  assert.equal(shouldRemind(manual, "1.4.4", now + 30 * day), true);
});

test("failed checks wait an hour and corrupt cached values cannot supply an offer", () => {
  const failure = restore(retryLater(available, now));
  assert.equal(checkDue(failure, now + hour - 1), false);
  assert.equal(checkDue(failure, now + hour), true);
  assert.deepEqual(readUpdateMemory("{", "1.4.2"), initial);
  const bad = restore({ installed: "1.4.2", available: "not-a-release", nextCheck: "tomorrow" });
  assert.equal(bad.available, undefined);
  assert.equal(checkDue(bad, now), true);
});
