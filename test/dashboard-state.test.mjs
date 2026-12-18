import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

// Transpile the production helpers so the suite also runs on Node 22 without TS flags.
const source = await readFile(new URL("../src/dashboard-state.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.ESNext } });
const { displayAccount, parseAutoRefresh, snapshotForAccount, isSnapshotStale, quotaAlert, lowQuota, shareQuery, runLimited } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString("base64")}`
);

test("emails are masked until revealed and only use matching snapshots, with aliases taking priority", () => {
  const email = "a***@example.test";
  const saved = { id: "a", email, label: email };
  const snapshot = { accountId: "a", account: { displayEmail: "alice@example.test" } };
  assert.equal(displayAccount(saved, snapshot).label, email);
  assert.equal(displayAccount(saved, snapshot, true).label, "alice@example.test");
  assert.equal(displayAccount(saved, snapshot).alias, "");
  assert.equal(displayAccount({ ...saved, email: null, label: "Codex 账号" }, snapshot, true).label, "alice@example.test");
  assert.equal(displayAccount(saved, { ...snapshot, accountId: "b" }, true).label, email);
  assert.equal(displayAccount(saved, null, true).label, email);
  assert.equal(displayAccount(saved, null).label, email);
  assert.equal(displayAccount({ ...saved, label: "项目组" }, snapshot).label, "项目组");
  assert.equal(displayAccount({ ...saved, label: "项目组" }, snapshot, true).label, "项目组");
  assert.equal(saved.label, email);
});

test("first launch defaults to 10 minutes while explicitly disabled stays disabled", () => {
  assert.equal(parseAutoRefresh(null), 10);
  assert.equal(parseAutoRefresh(""), 10);
  assert.equal(parseAutoRefresh("invalid"), 10);
  assert.equal(parseAutoRefresh("0"), 0);
  assert.equal(parseAutoRefresh("30"), 30);
  assert.equal(parseAutoRefresh("60"), 60);
});

test("external account switch or logout cannot reuse the previous account snapshot", () => {
  const old = { accountId: "account-a", capturedAt: 100 };
  assert.equal(snapshotForAccount(old, "account-b"), null);
  assert.equal(snapshotForAccount(old, null), null);
  assert.equal(snapshotForAccount(old, "account-a"), old);
  assert.equal(snapshotForAccount(null, "account-a"), null);
});

test("cached usage becomes stale after 30 minutes, without changing quota values", () => {
  const snapshot = { accountId: "account-a", capturedAt: 100, primary: { remainingPercent: 70 } };
  assert.equal(isSnapshotStale(snapshot, 100_000 + 29 * 60_000), false);
  assert.equal(isSnapshotStale(snapshot, 100_000 + 30 * 60_000), true);
  assert.equal(isSnapshotStale(null, Date.now()), false);
  assert.equal(snapshot.primary.remainingPercent, 70);
});

test("quota signals require fresh matching observations and explicit recovery", () => {
  const s = (n,allowed,id="a") => ({ accountId:id, capturedAt:99, primary:{remainingPercent:n}, ordinaryUsageAllowed:allowed });
  assert.equal(quotaAlert(null,s(5,false)),null);
  assert.equal(quotaAlert(s(80,true),s(5,false,"other")),null);
  assert.equal(quotaAlert(s(80,true),s(10,true)),"low");
  assert.equal(quotaAlert(s(10,true),s(1,true)),null);
  assert.equal(quotaAlert(s(80,true),s(80,false)),"blocked");
  assert.equal(quotaAlert(s(0,false),s(100,null)),null);
  assert.equal(quotaAlert(s(0,false),s(100,true)),"recovered");
  assert.equal(quotaAlert(s(0,false),{...s(100,true),capturedAt:45}),null);
});

test("model-only and expired windows never supply an ordinary low balance", () => {
  const regular = {accountId:"a",capturedAt:100,primary:{remainingPercent:65}};
  const model = {...regular,primary:{remainingPercent:5},groups:[{id:"model",primary:{remainingPercent:5}}]};
  assert.equal(lowQuota(model,100000),false);
  assert.equal(quotaAlert(regular,model),null);
  assert.equal(quotaAlert(regular,{...model,ordinaryUsageAllowed:false}),"blocked");
  assert.equal(lowQuota({...regular,primary:{remainingPercent:10.4}},100000),false);
  assert.equal(lowQuota({...regular,primary:{remainingPercent:0,resetsAt:100}},100000),false);
  assert.equal(quotaAlert(regular,{...model,groups:[...model.groups,{id:"codex",secondary:{remainingPercent:8}}]}),"low");
});

test("duplicate quota calls share work and release on failure", async () => {
  const map = new Map();
  let calls=0;
  const run = async () => { calls++; throw Error("offline"); };
  const a=shareQuery(map,"a",run);
  const b=shareQuery(map,"a",run);
  assert.equal(a,b);
  await assert.rejects(a,/offline/);
  assert.equal(calls,1);
  assert.equal(map.size,0);
  assert.equal(await shareQuery(map,"a",async()=>10),10);
});

test("bounded refresh respects parallelism and processes every account", async () => {
  let active=0,max=0;
  const ids=[];
  await runLimited([1,2,3,4,5],2,async id=>{
    max=Math.max(max,++active);ids.push(id);
    await Promise.resolve();active--;
  });
  assert.equal(max,2);
  assert.deepEqual(ids,[1,2,3,4,5]);
});
