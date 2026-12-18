import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import ts from "typescript";
const dashboard = await readFile(new URL("../src/dashboard-state.ts", import.meta.url), "utf8");
const helper = ts.transpileModule(dashboard, { compilerOptions: { module: ts.ModuleKind.ESNext } });
const source = (await readFile(new URL("../src/organize.ts", import.meta.url), "utf8"))
  .replace("./dashboard-state", "data:text/javascript;base64," + Buffer.from(helper.outputText).toString("base64"));
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { stableRelease, organize, readGroups, readHistory, readSubscriptionDates, sample, retention } = await import(
  "data:text/javascript;base64," + Buffer.from(outputText).toString("base64")
);
const id = "a".repeat(24),
  other = "b".repeat(24);

test("manual subscription dates only accept real calendar days and hashed account keys", () => {
  const raw = JSON.stringify({ [id]: "2028-02-29", [other]: "2027-02-29", unknown: "2026-12-17" });
  assert.deepEqual(readSubscriptionDates(raw), { [id]: "2028-02-29" });
  for (const date of ["2026-12-32", "2026-12-17T00:00:00Z", null, 123, { date: "2026-12-17" }])
    assert.deepEqual(readSubscriptionDates(JSON.stringify({ [id]: date })), {});
  assert.deepEqual(readSubscriptionDates("bad JSON"), {});
});
const snap = (at, v) => ({
  accountId: id,
  capturedAt: at,
  account: { workspaceName: "private" },
  primary: { remainingPercent: v, resetsAt: at + 200, windowDurationMins: 300 },
});

test("samples are bounded, never persist names, and reject model-only or reordered readings", () => {
  let h = sample({}, snap(600, 70), 600);
  h = sample(h, snap(650, 62), 650);
  assert.equal(h[id].length, 1);
  assert.equal(h[id][0].values[0], 62);
  assert.ok(!JSON.stringify(h).includes("private"));
  assert.equal(sample(h, snap(301, 83), 700), h);
  assert.equal(sample(h, { ...snap(700, 20), groups: [{ id: "other" }] }, 700), h);
  assert.deepEqual(readHistory(JSON.stringify(h), 650 + retention), {});
  assert.deepEqual(readHistory("invalid", 1000), {});
  assert.deepEqual(
    readHistory(JSON.stringify({ [id]: [{ at: 600, values: [-1, 110], minutes: [0, null] }] }), 700),
    {},
  );
});

test("search, group and sorting compose without mutating source accounts", () => {
  const accounts = [
    { id: other, label: "B", isActive: true },
    { id, label: "A" },
  ];
  const usage = { [id]: { snapshot: snap(900, 0) } };
  const groups = readGroups(JSON.stringify({ [id]: "Work", bad: "ignored" }));
  assert.deepEqual(groups, { [id]: "Work" });
  assert.deepEqual(organize(accounts, usage, groups, "Work", "PRIVATE", "active"), [accounts[1]]);
  assert.deepEqual(organize(accounts, usage, groups, "", "", "active"), [accounts[0]]);
  for (const order of ["name", "remaining", "reset"])
    assert.equal(organize(accounts, usage, groups, null, "", order, 900_000)[0].id, id);
  assert.equal(accounts[0].id, other);
});

test("only fresh default windows drive sorting and grouped samples", () => {
  const now = 5000;
  const accounts = [other, id].map(id => ({id,label:id}));
  const live = { ...snap(now, 99), groups: [
    {id:"model", primary:{remainingPercent:99}},
    {id:"codex", secondary:{remainingPercent:40, resetsAt:5300}},
  ] };
  assert.deepEqual(sample({},live,now)[id][0].values,[null,40]);
  for (const old of [
    {snapshot: {...snap(now,95),groups:[{id:"model"}]}},
    {snapshot: snap(now-3600,98)},
    {snapshot: snap(now-200,98)},
    {snapshot: snap(now,98),error:{}},
    {snapshot: snap(now,98),cached:true},
  ]) {
    const usage = {[id]: {snapshot:live}, [other]: old};
    for (const order of ["remaining","reset"])
      assert.equal(organize(accounts,usage,{},null,"",order,now*1000)[0].id,id);
  }
});

test("update check compares components numerically and rejects untrusted tags", () => {
  const release = { tag_name: "v1.10.2", draft: false, prerelease: false };
  assert.equal(stableRelease(release, "1.9.0"), "v1.10.2");
  assert.equal(stableRelease(release, "1.10.2"), null);
  assert.equal(stableRelease(release, "2.0.0"), null);
  for (const invalid of [
    { prerelease: true },
    { draft: true },
    { tag_name: "v1.3.5-beta" },
    { tag_name: "https://invalid.example" },
  ]) {
    assert.throws(() => stableRelease({ ...release, ...invalid }, "1.0.0"));
  }
});
