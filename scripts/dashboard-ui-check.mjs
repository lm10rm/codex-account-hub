import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { createServer } from "node:http";
import { build } from "vite";
import { checkHud } from "./hud-ui-check.mjs";

// Browser integration tests use a virtual IPC adapter; no Tauri process or real account is accessed.
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const releaseNotes = [
  "新增自动检查更新。升级后可选择是否开启，也可以随时在设置中更改。",
  "",
  "- 开启后，管理器每天向 `GitHub` 检查一次新版本。提醒只在看板位于前台且空闲时弹出。",
  "- 可以稍后提醒或跳过此版本。手动检查更新仍可查看跳过的版本。",
  "- 只有点击「**立即更新**」才会下载安装包。",
].join("\r\n");
const fixtures = `
const a = 'aaaaaaaaaaaaaaaaaaaaaaaa', b = 'bbbbbbbbbbbbbbbbbbbbbbbb';
const scenario = new URLSearchParams(location.search).get('scenario');
const originalNow = Date.now;
// Keep the simulated update clock stable across reloads without affecting other scenarios.
let offset = scenario === 'updates' ? Number(sessionStorage.getItem('update-clock')) : 0;
Date.now = () => originalNow() + offset;
export const state = { notifications: [], currentBackground:false, savedBackground:false, level:70, allowed:true, active: scenario === 'recovery' ? null : a, failure: scenario === 'auth-error' ? 'authentication_required' : scenario === 'stale' ? 'network' : scenario === 'recovery' ? 'local_io' : null, listeners: new Map(), mismatch: false, currentQueries: 0, savedQueries: 0, listCalls: 0, pendingLogin: null, renewed: false, switchCalls: 0, restartCalls: 0, recoveryCalls: 0 };
state.pausedIds = scenario === 'paused' ? [b] : undefined;
state.revision = 1;
state.savedIds = [];
state.subscriptionQueries = [];
state.loginCalls = [];
state.jsonRead = [];
state.jsonConfirmed = [];
state.jsonRevision = 0;
if (scenario === 'current-import') state.active = 'outside-account';
state.browserCalls = [];
state.copies = [];
state.diagnosticReads = 0;
state.updateChecks = 0;
state.updateInstalls = [];
state.offer = { version: "1.4.4", notes: ${JSON.stringify(releaseNotes)} };
// Keep the user's opt-out across simulated dashboard restarts.
state.hudSettings = {
  enabled: sessionStorage.getItem("test-hud-enabled") !== "false", style: "ball", alwaysOnTop: true,
  snap: true, opacity: 90, rememberPosition: true,
};
state.hudCommands = [];
export function progress(requestId, phase) {
  for (const callback of state.listeners.get('login-progress') || []) callback({ payload: { requestId, phase } });
}
export async function login(args) {
  state.loginCalls.push(args);
  state.loginRequest = args.requestId;
  progress(args.requestId, scenario === 'saving-login' ? 'saving' : 'waiting');
  await new Promise((resolve, reject) => { state.resolveLogin = resolve; state.rejectLogin = reject; });
}
export const accounts = [
  { id: a, label: '测试账号 A', email: 'a***@example.com', planType: 'plus', importedAt: 1 },
  { id: b, label: '测试账号 B', email: 'b***@example.com', planType: 'plus', importedAt: 1 },
];
if (scenario === "aliases") accounts[0].label = accounts[0].email;
if (scenario === "depleted") {
  for (const letter of ["c", "d"]) {
    accounts.push({ ...accounts[1], id: letter.repeat(24), label: "测试账号 " + letter.toUpperCase() });
  }
}
if (scenario === "same-name") {
  Object.assign(accounts[1], {id:'b'.repeat(18)+'aaaaaa',label:accounts[0].label,email:accounts[0].email});
}
if (scenario === "vault-issue") accounts[1].vaultIssue = "保险库加密文件缺失，请核对备份";
export function snapshot(id, old = false) {
  const now = Math.floor(Date.now()/1000);
  const subscription = scenario && scenario !== 'online-subscription' ? null :
    {until: now + (id === a ? 3600 * 52 : -86400), checkedAt: now - 172800};
  const displayEmail = id === a ? 'alice.work+project.long.address@example.com' : id === b ? 'ben@example.com' : 'chris@example.com';
  const result = { accountId: id, account: { accountType: 'chatgpt', displayEmail, email: id === a ? 'a***@example.com' : 'b***@example.com', planType: 'plus', subscription },
    primary: { usedPercent: id === a ? state.renewed ? 10 : 30 : 60, remainingPercent: id === a ? state.renewed ? 90 : 70 : 40, windowDurationMins: 300, resetsAt: Math.floor(Date.now() / 1000) + 3600 },
    secondary: null, rateLimitReachedType: null, resetCreditsAvailable: 2, capturedAt: Math.floor(Date.now() / 1000) - (old ? 1900 : 0) };
  if (scenario === "depleted") {
    const quota = (remainingPercent, windowDurationMins, hours) => ({
      remainingPercent, usedPercent: 100 - remainingPercent, windowDurationMins, resetsAt: now + hours * 3600,
    });
    result.ordinaryUsageAllowed = id === a;
    result.groups = [{
      id: "codex", name: "Codex", reason: id === a ? null : "rate_limit_reached",
      primary: id === b ? null : quota(id === a ? 100 : 0, 300, 3.5),
      secondary: quota(id === a ? 52 : id.startsWith("c") ? 61 : 0, 10080, 77),
    }];
  }
  return result;
}
window.__hubTest = { a, b, state, progress, advance: ms => {
  offset += ms;
  if (scenario === 'updates') sessionStorage.setItem('update-clock', String(offset));
}, emit: (event, payload) => { for (const callback of state.listeners.get(event) || []) callback({payload}); } };
`;
const core = `
import { state, accounts, snapshot, login } from 'virtual:hub-fixtures';
export class Channel {}
export async function invoke(command, args = {}) {
  const scenario = new URLSearchParams(location.search).get('scenario');
  switch (command) {
    case 'get_hud_settings': return state.hudSettings;
    case 'hud_disable':
    case 'set_hud_settings': {
      const disable = command === 'hud_disable';
      if (disable) state.hudCommands.push([command, args]);
      if (state.denySave) throw new Error("test write failure");
      if (disable) window.__hubTest.emit("hud-collapse");
      state.hudSettings = disable ? { ...state.hudSettings, enabled: false } : args.settings;
      sessionStorage.setItem("test-hud-enabled", String(state.hudSettings.enabled));
      window.__hubTest.emit("hud-settings-changed", state.hudSettings);
      return disable ? undefined : state.hudSettings;
    }
    case 'reset_hud_position': state.hudReset = true; return;
    case 'publish_hud': state.published = args.summary; return;
    case 'hud_init': {
      if (scenario === 'hud-guide') window.__hubTest.emit("hud-guide", { above: true, right: true });
      const now = Math.floor(Date.now()/1000);
      return { settings: state.hudSettings, summary: {
        theme: "light", label: "工作号", status: "ready", windows: [
          { remainingPercent: 68, windowDurationMins: 300, resetsAt: now + 5040 },
          { remainingPercent: 42, windowDurationMins: 10080, resetsAt: now + 280800 },
        ], capturedAt: now - 120, canRefresh: true,
      }};
    }
    case 'hud_menu': case 'hud_drag': case 'hud_open_main': case 'hud_refresh': case 'hud_expand':
      state.hudCommands.push([command, args]); return;
    case 'recovery_status': return { messages: scenario === 'startup-recovery' ? ['恢复记录暂时无法处理，请重试恢复'] : [], needsAttention: scenario === 'startup-recovery', restartSuggested: scenario === 'restart-needed' };
    case 'retry_recovery': state.recoveryCalls++; return { messages: ['已从加密恢复记录还原上次有效登录。'], needsAttention: false, restartSuggested: true };
    case 'restart_codex':
      state.restartCalls++;
      state.restartForce = args.force;
      if (state.exitFailure)
        return { succeeded: false, code: state.exitFailure.code, warning: state.exitFailure.message };
      if ((scenario === 'startup-recovery' || scenario === 'restart-failure') && state.restartCalls === 1)
        return { succeeded: false, code: 'desktop_exit_timeout', warning: 'Codex 桌面端尚未退出' };
      if (scenario === 'restart-failure') await new Promise(resolve => { state.releaseExit = resolve; });
      return { succeeded: true, code: null, warning: null };
    case 'cancel_login':
      if (args.requestId !== state.loginRequest || scenario === 'saving-login') return false;
      setTimeout(() => state.rejectLogin('登录已取消'), 30);
      return true;
    case 'add_account_with_login':
      await login(args);
      if (scenario === 'saving-login' || scenario === 'cleanup-login') {
        const added = { ...accounts[1], label:'测试账号 C', email:'c***@example.com', id:'cccccccccccccccccccccccc' };
        if (scenario === 'saving-login') added.label = added.email;
        accounts.push(added);
        return {account:added, currentAuthUpdated:false, cleanupPending:scenario === 'cleanup-login'};
      }
      return {account:accounts[0], currentAuthUpdated:false, cleanupPending:false};
    case 'begin_json_import': state.jsonOwner = args.requestId; return;
    case 'close_json_import':
      if (state.jsonOwner === args.requestId) state.jsonOwner = null;
      return;
    case 'preview_json_import': {
      if (args.requestId !== state.jsonOwner) throw "预览已失效";
      state.jsonRead.push(args.source);
      const item = { source: '备份.json', email: 'c***@example.test', status: 'ready', message: '待在线验证' };
      if (args.source === 'picker' && state.cancelPick) return null;
      return {
        revision: ++state.jsonRevision,
        rows: args.source === 'paste' ? [{ ...item, source: '剪贴板文本' }] : [
          item, { ...item, source: 'B.json', email: 'b***@example.test', status: 'duplicate', message:'已保存相同授权' },
          { ...item, source: 'invalid.json', email: null, status:'invalid', message: 'JSON 格式错误' },
          { ...item, source: 'D.json', email: 'd***@example.test' },
          { ...item, source: 'E.json', email: 'e***@example.test' },
        ],
      };
    }
    case 'confirm_json_import': {
      if (args.index === state.expiredIndex) throw '预览已失效，请重新选择文件或粘贴';
      if (args.requestId !== state.jsonOwner || args.revision !== state.jsonRevision || ![0,3].includes(args.index))
        throw '错误的导入目标';
      if (scenario === "stop-import" && args.index === 0) await new Promise(resolve => { state.continueImport = resolve; });
      const firstFailure = args.index === 3 && !state.jsonConfirmed.includes(3);
      state.jsonConfirmed.push(args.index);
      if (firstFailure) return { status:'failed', message:'网络异常', retryable:true, usage:null };
      const id = args.index === 0 ? 'file-c' : 'file-d';
      accounts.push({ ...accounts[0], id, label:args.label || '备份账号 ' + id, email:'c***@example.test' });
      return { status:'imported', message:'已导入', retryable:false, usage:snapshot(id) };
    }
    case 'rename_saved_account': {
      const account = accounts.find(a => a.id === args.accountId);
      account.label = args.label || account.email;
      return { ...account, isActive: false };
    }
    case 'delete_saved_account':
      if (args.accountId === state.active || args.accountId !== accounts[1].id) throw "错误的删除目标";
      accounts.pop();
      return "本机缓存未完全清理";
    case 'import_current_account':
      if (scenario === 'current-import')
        accounts.push({ ...accounts[0], id:state.active, label:'当前导入' });
      if (args.expectedId !== state.active || args.expectedRevision !== state.revision) throw '登录已变化';
      state.syncNeeded = false;
      state.updated = args.expectedId;
      return accounts.find(a => a.id === state.active);
    case 'detach_account':
      if (args.accountId !== state.active) throw '登录已变化';
      state.detachCalls = (state.detachCalls || 0)+1;
      if (state.detachCalls === 1) throw {code:'desktop_busy',message:'Codex 仍有活动任务。'};
      state.active = null;
      state.revision++;
      return {succeeded:true,warning:null};
    case 'open_login_browser':
      state.browserCalls.push(args);
      if (args.browser === 'chrome') throw '没有找到 Chrome，请使用其他浏览器';
      return;
    case 'copy_login_url': state.copies.push(args); return;
    case 'get_diagnostics':
      state.diagnosticReads++;
      return { version: '1.4.0', cli: 'fixture-cli', events: [
        { at: Math.floor(Date.now() / 1000), account: '账号 …f0ab12', action: '额度查询', detail: 'account/read · TOKEN_REVOKED' },
      ] };
    case 'export_diagnostics': return 'downloads/test-diagnostics.json';
    case 'cleanup_login_browsers': return 2;
    case 'list_saved_accounts':
      state.listCalls++;
      if (state.pendingLogin) await state.pendingLogin;
      return { pausedIds: state.pausedIds, revision:state.revision, syncNeeded:state.syncNeeded, accounts: accounts.map(a => ({ ...a, identityPending: scenario === "pending" && a.id !== state.active, isActive: a.id === state.active })), currentAccountId: state.active, access: { mode: scenario === 'readonly' ? 'keyring' : 'file', reason: scenario === 'readonly' ? '只读模式' : null } };
    case 'discover_runtime': return { codexPath: 'fixture', codexHome: 'fixture', codexVersion: 'fixture', source: '桌面安装包', canLogin: true };
    case 'load_usage_cache': return ['stale','aliases'].includes(scenario) ? { [accounts[0].id]: snapshot(accounts[0].id, true) } : {};
    case 'load_subscription_cache': {
      if (scenario !== 'online-subscription') return {};
      const accountId = accounts[0].id, now = Math.floor(Date.now() / 1000);
      return { [accountId]: { accountId, until: now + 100 * 3600, checkedAt: now - 30, willRenew: false } };
    }
    case 'query_subscription': {
      const { accountId } = args;
      state.subscriptionQueries.push(accountId);
      if (scenario !== 'online-subscription' || state.subscriptionFailed) throw '暂时无法获取订阅信息';
      const checkedAt = Math.floor(Date.now() / 1000);
      return accountId === accounts[0].id
        ? { accountId, checkedAt, until: checkedAt + 172 * 3600, willRenew: true }
        : { accountId, checkedAt, until: checkedAt - 86400, graceUntil: checkedAt + 52 * 3600, willRenew: true, isDelinquent: true };
    }
    case 'query_current_usage':
      state.currentQueries++; state.currentBackground=args.background;
      if (new URLSearchParams(location.search).get('scenario') === 'concurrent-reauth' && state.currentQueries === 1) {
        const old = snapshot(state.active);
        await new Promise(resolve => { state.releaseQuery = resolve; });
        return old;
      }
      await new Promise(resolve => setTimeout(resolve, 30));
      if (state.failure) throw { code: state.failure, message: state.failure === 'authentication_required' ? '登录失效，请重新授权' : state.failure === 'local_io' ? '当前认证文件损坏，可切换到已保存账号恢复' : '网络连接失败', reauthRequired: state.failure === 'authentication_required' };
      if (scenario==='groups') {
        const snap=snapshot(state.active);
        snap.account.workspaceName='研发空间';
        snap.userVerified=true; snap.workspaceVerified=true; snap.ordinaryUsageAllowed=state.allowed;
        snap.primary.remainingPercent=state.level;
        snap.groups=[
          {id:'codex',primary:snap.primary,secondary:null,reason:state.reason,spendControlReached:state.spend},
          {id:'special',name:'模型专属',model:'example-model',secondary:{...snap.primary,remainingPercent:0,windowDurationMins:10080},reason:'rate_limit_reached'},
        ];
        if (state.modelOnly) {
          snap.groups.shift();
          snap.resetCreditsSkipped = true;
          snap.resetCreditsCheckedAt = snap.capturedAt - 600;
        }
        return snap;
      }
      return snapshot(state.active);
    case 'query_saved_usage':
      state.savedQueries++; state.savedBackground=args.background;
      state.savedIds.push(args.accountId);
      if (scenario === 'cleanup-query' && !state.recoveryCalls)
        throw {code:'local_io',message:'额度已读取，隔离授权回写或清理未完成',needsRecovery:true};
      if (scenario === 'paused') state.pausedIds = [];
      await new Promise(resolve => setTimeout(resolve, 50));
      if (scenario === 'same-name') {
        const usage = snapshot(args.accountId);
        usage.account.workspaceName = '研发空间乙';
        return usage;
      }
      return snapshot(state.mismatch ? accounts[0].id : args.accountId);
    case 'reauthorize_account':
      if (scenario === 'cancel-reauth') await login(args);
      if (state.releaseQuery) {
        state.pendingLogin = new Promise(resolve => setTimeout(resolve, 100));
        state.releaseQuery();
        await state.pendingLogin;
        state.renewed = true;
        state.pendingLogin = null;
      }
      state.failure = null;
      state.reauthCount = (state.reauthCount || 0) + 1;
      return { account: accounts.find(a => a.id === args.accountId), currentAuthUpdated: args.accountId === state.active, cleanupPending:scenario === 'cleanup-reauth' };
    case 'switch_saved_account':
      state.switchCalls++;
      state.force = args.force; state.offline = args.offline;
      if (state.exitFailure) throw state.exitFailure;
      if ((scenario === 'close-timeout' && !args.force) || (scenario === 'retry-exit' && state.switchCalls === 1))
        throw { code: 'desktop_exit_timeout', message: 'Codex 桌面端尚未退出' };
      if (scenario === 'retry-exit') await new Promise(resolve => { state.releaseExit = resolve; });
      if (scenario === 'desktop-pid') {
        if (!args.force) throw '退出超时：Codex 仍在运行';
        throw { code: 'desktop_exit', message: '无法核验 Codex 桌面进程 PID 4321，已取消切换' };
      }
      if (scenario === 'switch-recovery')
        throw { code: 'recovery_required', message: '上次认证更新未完成' };
      state.active = args.accountId; state.failure = null;
      return {
        account: accounts.find(a => a.id === args.accountId),
        cleanupPending: scenario === 'cleanup-switch',
        restartRequested: args.restartCodex, restartSucceeded: args.restartCodex && !['restart-failure','cleanup-switch'].includes(scenario),
        codexWasRunning: args.restartCodex, processesClosed: args.restartCodex ? 2 : 0,
        restartWarning: scenario === 'restart-failure' ? '未检测到 Codex 启动' : null,
      };
    case 'update_tray_current_account': state.tray=args; return;
    case 'notify_quota': state.notifications.push(args.kind); return;
    case 'check_update':
      state.updateChecks++;
      if (state.deferUpdate) {
        state.deferUpdate = false;
        await new Promise(resolve => { state.finishUpdateCheck = resolve; });
      }
      if (state.updateError) throw state.updateError;
      return state.offer;
    case 'install_update':
      state.updateInstalls.push(args.version);
      state.progress = args.progress;
      args.progress.onmessage({ phase: 'downloading', received: 3 * 1024 ** 2, total: 4 * 1024 ** 2 });
      return new Promise((resolve, reject) => { state.rejectUpdate = reject; });
    case 'cancel_update': state.rejectUpdate('已取消下载。'); return;
    case 'open_release_page': state.opened=true; return;
    case 'diagnose_environment': return {version:'1.2.2',cli:'fixture',source:'桌面安装包',login:true,handshake:true,desktop:true,mode:'file',reason:null,pending:0,concurrency:3};
    default: throw new Error('Unexpected test command: ' + command);
  }
}
`;
const events = `
import { state } from 'virtual:hub-fixtures';
export async function listen(event, callback) {
  const listeners = state.listeners.get(event) || new Set();
  state.listeners.set(event, listeners); listeners.add(callback);
  return () => listeners.delete(callback);
}
`;
const modules = new Map([
  ["@tauri-apps/api/core", core],
  ["@tauri-apps/api/event", events],
  ["virtual:hub-fixtures", fixtures],
]);
const bundle = await build({
  configFile: false,
  root: fileURLToPath(new URL("../", import.meta.url)),
  esbuild: { jsx: "automatic" },
  plugins: [
    {
      name: "fixture-ipc",
      enforce: "pre",
      resolveId(id) {
        if (modules.has(id)) return `\0${id}`;
      },
      load(id) {
        return modules.get(id.slice(1));
      },
    },
  ],
  build: { write: false, minify: false, rollupOptions: {
    input: ["index.html", "hud.html"].map(file => fileURLToPath(new URL("../" + file, import.meta.url))),
  } },
});
const assets = new Map(
  bundle.output.map((item) => [item.fileName, item.type === "chunk" ? item.code : item.source]),
);
const server = createServer((request, response) => {
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  const name = pathname === "/" ? "index.html" : pathname.slice(1);
  if (!assets.has(name)) {
    response.writeHead(404);
    response.end();
    return;
  }
  response.setHeader(
    "Content-Type",
    name.endsWith(".html") ? "text/html; charset=utf-8" : name.endsWith(".css") ? "text/css" : "text/javascript",
  );
  response.end(assets.get(name));
});
let browser;
try {
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${server.address().port}`;
  browser = await chromium.launch({ channel: process.env.TEST_BROWSER_CHANNEL || "msedge", headless: true });
  const page = await browser.newPage({ viewport: { width: 1120, height: 760 } });
  await page.route("**/*", route => route.request().url().startsWith(base + "/") ? route.continue() : route.abort());
  const errors = [];
  if (process.env.DEBUG_HUB_UI) {
    page.on("request", (request) => console.log("REQUEST", request.url()));
    page.on("response", (response) => console.log("RESPONSE", response.status(), response.url()));
    page.on("console", (message) => console.log("BROWSER", message.text()));
  }
  page.setDefaultTimeout(10_000);
  page.on("pageerror", (error) => {
    errors.push(error.message);
    console.error(error.message);
  });
  const row = (label) =>
    page.locator(".account-row").filter({ has: page.getByRole("heading", { name: label, exact: true }) });
  const settled = async (rows = 2) => {
    await page.waitForFunction(
      (count) =>
        document.querySelectorAll(".account-row").length === count &&
        !document.querySelector(".sync-state.loading") &&
        !document.querySelector(".spin"),
      rows,
    );
  };
  const check = (condition, message) => {
    assert.ok(condition, message);
    console.log(`PASS ${message}`);
  };

  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto(base, { waitUntil: "commit" });
  await settled();
  check(await page.evaluate(() => document.documentElement.dataset.theme === "light"), "系统深色时首次启动仍默认日间模式");
  const compactButton = page.getByRole("button", { name: "紧凑列表" });
  const detailButton = page.getByRole("button", { name: "详细视图" });
  check(await compactButton.getAttribute("aria-pressed") === "true" && await page.locator(".compact").isVisible()
    && (await compactButton.boundingBox()).x < (await detailButton.boundingBox()).x, "首次默认紧凑列表，切换按钮左紧凑右详细");
  await page.evaluate(() => {
    localStorage.setItem("codex-account-hub-theme", "dark");
    localStorage.setItem("hub-layout", "detail");
    localStorage.setItem("hub-update-auto", "off");
  });
  await page.reload();
  await settled();
  check(await page.evaluate(() => document.documentElement.dataset.theme === "light" &&
    !localStorage.getItem("codex-account-hub-theme-choice")), "升级时忽略旧版自动保存的深色，默认日间模式");
  await page.emulateMedia({ colorScheme: "light" });
  check(await page.locator(".compact").isVisible(), "从旧版详细视图升级后首次打开紧凑列表");
  await detailButton.click();
  await page.reload();
  await settled();
  check(await detailButton.getAttribute("aria-pressed") === "true" && !await page.locator(".compact").count(),
    "手动切换详细视图后重启保留选择");
  const settings = async () => page.getByRole("button", { name: "设置", exact: true }).click();
  const capture = async (name) => {
    if (process.env.HUB_PREVIEW)
      await page.screenshot({ path: process.env.HUB_PREVIEW + "/" + name + ".png", fullPage: true });
  };
  const closePanel = async () =>
    page.getByRole("dialog").getByRole("button", { name: "关闭", exact: true }).click();
  await settings();
  check(
    (await page
      .getByRole("dialog")
      .getByRole("combobox", { name: /自动刷新/ })
      .inputValue()) === "10",
    "首次默认 10 分钟刷新",
  );
  const autoUpdate = page.getByRole("checkbox", { name: "自动检查更新" });
  check(!await autoUpdate.isChecked() && await page.evaluate(() => !window.__hubTest.state.updateChecks),
    "关闭自动检查后打开设置不请求更新");
  const checkUpdate = page.getByRole("button", { name: "检查更新" });
  const updateDialog = page.getByRole("dialog", { name: "发现新版本 v1.4.4" });
  const checkReleaseNotes = async (source) => {
    const notes = updateDialog.locator(".update-notes");
    const items = notes.locator("ul > li");
    check(await notes.locator("p").filter({ hasText: "新增自动检查更新" }).isVisible() &&
      await items.count() === 3 && await items.first().locator("code").innerText() === "GitHub" &&
      await items.last().locator("strong").innerText() === "立即更新" &&
      await items.last().textContent() === "只有点击「立即更新」才会下载安装包。",
      source + "将更新说明渲染成段落、列表和行内样式，隐藏 Markdown 标记");
  };
  await checkUpdate.click();
  await updateDialog.waitFor();
  await checkReleaseNotes("手动检查");
  await capture("update-offer");
  await page.setViewportSize({ width: 760, height: 600 });
  check(await updateDialog.evaluate((dialog) => {
    const notes = dialog.querySelector(".update-notes");
    const actions = dialog.querySelector(".dialog-actions").getBoundingClientRect();
    return notes.scrollWidth <= notes.clientWidth && dialog.scrollHeight <= dialog.clientHeight &&
      actions.bottom <= innerHeight;
  }), "最小窗口的更新说明不横向溢出，操作按钮完整可见");
  await capture("update-compact");
  await page.setViewportSize({ width: 1120, height: 760 });
  check(await page.evaluate(() => {
    const { updateChecks, opened, updateInstalls } = window.__hubTest.state;
    return updateChecks === 1 && !opened && updateInstalls.length === 0;
  }), "检查更新显示更新说明，确认前不下载、不跳转");
  await page.getByRole("button", { name: "暂不更新" }).click();
  await checkUpdate.click();
  await page.getByRole("button", { name: "立即更新" }).click();
  await page.getByText("正在下载 75%").waitFor();
  await page.getByText("3.0 / 4.0 MB").waitFor();
  await page.keyboard.press("Escape");
  check(await page.getByRole("progressbar", { name: "下载进度" }).isVisible(), "下载期间按 Esc 不会丢失更新状态");
  await capture("update-progress");
  check(await page.evaluate(() => {
    const { state, emit } = window.__hubTest;
    const before = state.listCalls;
    emit("tray-refresh-requested");
    return before === state.listCalls;
  }), "更新时暂停托盘触发的刷新");
  await page.evaluate(() => window.__hubTest.state.progress.onmessage({phase: 'downloading', received: 1048576, total: null}));
  await page.getByText("1.0 MB", { exact: true }).waitFor();
  await page.getByRole("button", { name: "取消下载" }).click();
  await page.getByText("已取消下载。").waitFor();
  await page.getByRole("button", { name: "重试更新" }).click();
  await page.getByText("正在下载 75%").waitFor();
  await page.evaluate(() => window.__hubTest.state.progress.onmessage({ phase: "verifying" }));
  await page.getByText("正在验证更新包签名…").waitFor();
  await page.evaluate(() => window.__hubTest.state.rejectUpdate("签名不符，已停止更新。"));
  await page.getByText("签名不符，已停止更新。").waitFor();
  check(await page.evaluate(() => window.__hubTest.state.updateInstalls.join(",") === "1.4.4,1.4.4"),
    "未知大小、取消、重试和验签失败均可恢复，安装只传已确认的版本");
  await page.getByRole("button", { name: "重试更新" }).click();
  await page.getByText("正在下载 75%").waitFor();
  await page.evaluate(() => window.__hubTest.state.progress.onmessage({ phase: "waiting" }));
  await page.getByText(/正在等待其他操作完成/).waitFor();
  await page.evaluate(() => window.__hubTest.state.progress.onmessage({ phase: "installing" }));
  await page.getByText(/管理器即将重启/).waitFor();
  check(!await page.getByRole("button", { name: "取消下载" }).count(), "进入安装阶段后隐藏取消按钮");
  await page.evaluate(() => window.__hubTest.state.rejectUpdate("无法启动安装程序。"));
  await page.getByText("无法启动安装程序。").waitFor();
  await page.getByRole("button", { name: "暂不更新" }).click();
  await page.evaluate(() => { window.__hubTest.state.offer = null; });
  await checkUpdate.click();
  await page.getByText("已是最新稳定版本。").waitFor();
  await page.evaluate(() => { window.__hubTest.state.updateError = "检查更新失败"; });
  await checkUpdate.click();
  await page.getByText("检查更新失败", { exact: true }).waitFor();
  await page.getByRole("button", { name: /前往 GitHub/ }).click();
  check(await page.evaluate(() => window.__hubTest.state.opened), "只通过固定发布页命令打开更新");
  await closePanel();
  check(
    (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
    "当前账号额度正确",
  );

  await capture("detail");
  check(
    (await page.locator(".account-title").allTextContents()).join("|") === "测试账号 A当前账号|测试账号 B",
    "账号标题只显示名称和当前账号标记，不显示标识后缀",
  );
  const currentDate = row("测试账号 A").locator(".subscription-date");
  const otherDate = row("测试账号 B").locator(".subscription-date");
  check(
    (await currentDate.locator(".subscription-source").innerText()) === "本地" &&
      (await currentDate.innerText()).includes("剩 2 天") && (await otherDate.innerText()).includes("待更新"),
    "订阅日期按账号展示，历史截止时间只提示待更新",
  );
  await otherDate.click();
  const subscriptionPanel = page.getByRole("dialog", { name: "订阅日期" });
  check(
    /UTC[+-]\d\d:\d\d/.test(await subscriptionPanel.innerText()) && (await subscriptionPanel.innerText()).includes("上次检查"),
    "订阅详情提供精确时区和独立的检查时间",
  );
  await capture("subscription");
  await subscriptionPanel.getByLabel("手动记录截止日期").fill("2035-04-17");
  await subscriptionPanel.getByRole("button", { name: "保存日期" }).click();
  await page.reload();
  await settled();
  check(
    (await otherDate.innerText()).includes("手动记录 2035-04-17") && (await currentDate.innerText()).includes("剩 2 天"),
    "手动日期可跨重启保留且只覆盖所选账号",
  );
  await otherDate.click();
  await subscriptionPanel.getByRole("button", { name: "恢复自动读取" }).click();
  check(
    (await otherDate.innerText()).includes("待更新") && !(await page.evaluate(() => localStorage.getItem("hub-subscription-dates"))),
    "恢复自动读取会移除手动日期",
  );
  await page.getByRole("button", { name: "紧凑列表" }).click();
  await page.setViewportSize({ width: 760, height: 600 });
  await capture("compact");
  check(
    await currentDate.evaluate((el) => el.clientHeight < 24 && el.scrollWidth <= el.clientWidth),
    "紧凑布局在最小窗口单行显示订阅日期和剩余天数",
  );
  check(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth && !!document.querySelector(".compact"),
    ),
    "紧凑视图适应最小宽度",
  );
  await row("测试账号 B").getByRole("button", {name:"切换并重启"}).click();
  const hint = page.locator("#dialog-identity");
  check(await hint.isVisible() && (await hint.innerText()).includes("b***@example.com") &&
    (await hint.innerText()).includes("…bbbbbb"), "紧凑确认保留目标脱敏邮箱和本地短码");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: /低额度/ }).click();
  check(await page.getByRole("button", { name: "清除筛选" }).isVisible(), "低额度筛选为空可恢复");
  await page.getByRole("button", { name: "清除筛选" }).click();
  await page.setViewportSize({ width: 1120, height: 760 });
  await page.getByRole("button", { name: "详细视图" }).click();
  if (!process.env.HUB_PANELS_ONLY) {
    const beforeFocus = await page.evaluate(() => ({
      current: window.__hubTest.state.currentQueries,
      saved: window.__hubTest.state.savedQueries,
      list: window.__hubTest.state.listCalls,
    }));
    await page.evaluate(() => {
      for (let i = 0; i < 5; i++) {
        window.dispatchEvent(new Event("blur"));
        window.dispatchEvent(new Event("focus"));
        window.dispatchEvent(new Event("resize"));
        window.__hubTest.emit("tauri://move");
      }
    });
    await page.waitForTimeout(200);
    check(
      await page.evaluate(
        (expected) =>
          window.__hubTest.state.currentQueries === expected.current &&
          window.__hubTest.state.savedQueries === expected.saved &&
          window.__hubTest.state.listCalls === expected.list,
        beforeFocus,
      ),
      "拖动相关的网页焦点和移动事件不触发刷新",
    );
    await page.evaluate(() => {
      for (let i = 0; i < 5; i++) window.__hubTest.emit("tauri://focus");
    });
    await page.waitForFunction((previous) => window.__hubTest.state.listCalls > previous, beforeFocus.list);
    await page.waitForTimeout(200);
    check(
      await page.evaluate(
        (expected) =>
          window.__hubTest.state.currentQueries === expected.current &&
          window.__hubTest.state.savedQueries === expected.saved &&
          window.__hubTest.state.listCalls === expected.list + 1,
        beforeFocus,
      ),
      "重复窗口激活合并身份检查，账号未变不查询额度",
    );

    await page.evaluate(() => {
      window.__hubTest.state.active = window.__hubTest.b;
      window.__hubTest.emit("tauri://focus");
    });
    await page.waitForFunction(
      () => document.querySelector(".account-row.active h3")?.textContent === "测试账号 B",
    );
    await settled();
    check(
      (await row("测试账号 B").locator(".quota-heading strong").first().innerText()) === "40%",
      "外部换号后身份与额度同步",
    );
    check(
      (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
      "旧账号没有串入新账号额度",
    );

    await page.evaluate(() => {
      window.__hubTest.state.active = window.__hubTest.a;
      window.__hubTest.advance(11 * 60_000);
      window.__hubTest.emit("background-refresh-clock");
    });
    await page.waitForFunction(
      () => document.querySelector(".account-row.active h3")?.textContent === "测试账号 A",
    );
    await settled();
    check(
      (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
      "后台时钟触发时重新识别外部换号",
    );

    check(
      await page.evaluate(
        () => window.__hubTest.state.currentBackground && window.__hubTest.state.savedBackground,
      ),
      "后台刷新使用轻量查询模式",
    );

    await page.goto(`${base}/?scenario=auth-error`);
    await settled();
    check(
      (await row("测试账号 A").locator(".account-error").innerText()).includes("登录失效"),
      "首次查询失败在当前卡片显示错误",
    );
    await row("测试账号 A").getByRole("button", { name: "重新授权", exact: true }).click();
    await page.waitForFunction(() =>
      [...document.querySelectorAll(".notice-bar")].some((el) =>
        el.textContent.includes("当前登录和保险库已更新"),
      ),
    );
    await settled();
    check(
      (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
      "重新授权完成后自动刷新并恢复额度",
    );

    check(await page.evaluate(() => window.__hubTest.state.savedQueries === 1), "重新授权只刷新该账号");

    await page.goto(`${base}/?scenario=paused`);
    await settled();
    check((await row("测试账号 B").locator(".account-error").innerText()).includes("已暂停"), "重启后保留授权失效提示");
    await page.getByRole("button", { name: "刷新全部", exact: true }).click();
    await settled();
    check(await page.evaluate(() => {
      const {state,b} = window.__hubTest;
      return state.savedQueries === 0 && !state.subscriptionQueries.includes(b);
    }), "已失效授权跳过批量额度和订阅刷新");
    await row("测试账号 B").getByRole("button", { name: "测试账号 B 更多操作" }).click();
    await row("测试账号 B").getByRole("button", { name: "手动验证授权" }).click();
    await settled();
    check(await row("测试账号 B").getByRole("button", {name: "切换并重启"}).isVisible(), "单条验证成功后解除暂停");

    await page.goto(`${base}/?scenario=sync`);
    await settled();
    await page.evaluate(() => {
      window.__hubTest.state.revision++;
      window.__hubTest.state.syncNeeded = true;
      window.__hubTest.emit("tauri://focus");
    });
    await page.getByRole("button", {name: "更新已保存授权"}).click();
    check(await page.evaluate(() => !window.__hubTest.state.updated), "同一账号在外部重新登录后先确认再更新");
    await page.getByRole("button", { name: "确认更新" }).click();
    await page.waitForFunction(() => window.__hubTest.state.updated === window.__hubTest.a);
    await settled();
    check(await page.evaluate(() => window.__hubTest.state.savedQueries === 1), "同账号变更和导入不查询其他账号");

    await row("测试账号 A").getByRole("button", { name: "测试账号 A 更多操作" }).click();
    await row("测试账号 A").getByRole("button", { name: "退出并保留授权" }).click();
    check(await page.evaluate(() => !window.__hubTest.state.detachCalls), "保留授权退出需确认");
    await page.getByRole("button", { name: "退出并重启", exact:true }).click();
    await page.getByRole("button", { name: "重试正常退出" }).waitFor();
    check(await page.evaluate(() => window.__hubTest.state.active === window.__hubTest.a) &&
      !(await page.getByRole("button", {name:/强制关闭/}).count()), "进行中的任务阻止退出，无法强制关闭");
    await page.getByRole("button", { name: "重试正常退出" }).click();
    await page.waitForFunction(() => window.__hubTest.state.active === null && !document.querySelector(".account-row.active"));
    check(await page.locator(".account-row").count() === 2, "退出当前登录后保留账号池");

    await page.goto(`${base}/?scenario=concurrent-reauth`);
    await page.waitForFunction(() => typeof window.__hubTest.state.releaseQuery === "function");
    await row("测试账号 A").getByRole("button", { name: "测试账号 A 更多操作" }).click();
    await row("测试账号 A")
      .getByRole("button", { name: /重新授权/ })
      .click();
    await page.waitForFunction(
      () =>
        window.__hubTest.state.currentQueries >= 2 &&
        document.querySelector(".account-row.active .quota-heading strong")?.textContent === "90%",
    );
    check(true, "授权完成与旧查询重叠时仍执行后续刷新");

    await page.goto(`${base}/?scenario=recovery`);
    await settled();
    await row("测试账号 A").getByRole("button", { name: "测试账号 A 更多操作" }).click();
    await row("测试账号 A").getByRole("button", { name: "仅切换账号" }).click();
    await page.getByRole("button", { name: "确认切换", exact: true }).click();
    await page.waitForFunction(
      () => document.querySelector(".account-row.active h3")?.textContent === "测试账号 A",
    );
    await settled();
    check(
      (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
      "主认证异常时可通过已保存账号恢复",
    );

    await page.goto(`${base}/?scenario=stale`);
    await settled();
    check(
      (await row("测试账号 A").locator(".sync-state").innerText()).includes("数据陈旧"),
      "旧缓存明确标注数据陈旧",
    );
    check(
      (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
      "网络失败保留最后成功额度",
    );
    await page.evaluate(() => {
      window.__hubTest.state.mismatch = true;
    });
    await page.getByRole("button", { name: "刷新全部" }).click();
    await settled();
    check(
      (await row("测试账号 B").locator(".account-error").innerText()).includes("额度与账号不一致"),
      "错误归属的响应被拒绝",
    );
    check(
      (await row("测试账号 B").locator(".quota-heading strong").first().innerText()) === "40%",
      "错误归属响应不覆盖已有额度",
    );
    await page.goto(`${base}/?scenario=same-name`);
    await settled();
    await page.setViewportSize({width:760,height:600});
    await page.getByRole("button", {name:"紧凑列表"}).click();
    await page.locator(".account-row:not(.active) .switch-primary").click();
    check(await hint.isVisible() && (await hint.innerText()).includes("研发空间乙") &&
      (await hint.innerText()).includes("…bbaaaaaa") && await page.locator(".account-row.active .identity-hint").isVisible(),
      "同名同邮箱且短码冲突时，紧凑确认显示工作区和加长短码");
    await page.keyboard.press("Escape");
    await page.getByRole("button", {name:"详细视图"}).click();
    await page.goto(`${base}/?scenario=aliases`);
    await settled();
    const fullEmail = "alice.work+project.long.address@example.com";
    const maskedEmail = "a***@example.com";
    const reveal = page.getByRole("button", { name: "显示完整邮箱" });
    const conceal = page.getByRole("button", { name: "隐藏完整邮箱" });
    check(await row(maskedEmail).isVisible() && await page.locator(".active-line strong").innerText() === maskedEmail &&
      await page.evaluate(() => window.__hubTest.state.tray.label === "a***@example.com"),
      "启动读取缓存和刷新后，卡片、当前登录和托盘默认保持脱敏");
    await capture("email-hidden");
    await reveal.click();
    check(await row(fullEmail).isVisible() && await row("测试账号 B").locator("h3").getAttribute("title") === "ben@example.com" &&
      await page.evaluate(() => window.__hubTest.state.currentQueries === 1 && window.__hubTest.state.savedQueries === 1),
      "点击眼睛立即显示已有邮箱，保留别名，不额外查询");
    await page.getByRole("button", {name:"紧凑列表"}).click();
    await row(fullEmail).locator("h3").hover();
    await capture("aliases");
    check(await row(fullEmail).locator("h3").evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth)
      && await page.evaluate(() => window.__hubTest.state.tray.label === "alice.work+project.long.address@example.com"),
      "无别名时紧凑卡片显示完整邮箱，托盘同步");
    await row(fullEmail).locator(".alias-edit").click();
    const aliasInput = page.locator(".dialog-field input");
    check(await aliasInput.inputValue() === "", "默认名称不填入别名编辑框");
    await aliasInput.fill("  工作主号  ");
    await aliasInput.press("Enter");
    await row("工作主号").waitFor();
    await conceal.click();
    await page.getByRole("button", {name:"刷新全部"}).click();
    await settled();
    check(await row("工作主号").locator("h3").getAttribute("title") === "a***@example.com"
      && await page.evaluate(() => window.__hubTest.state.tray.label === "工作主号"),
      "别名跨刷新保留，悬停显示脱敏邮箱，托盘使用别名");
    for (const query of ["工作主号", "alice.work"]) {
      await page.getByRole("searchbox").fill(query);
      await settled(1);
      check(await row("工作主号").isVisible(), "支持搜索 " + query);
    }
    await page.getByRole("searchbox").fill("");
    await row("工作主号").locator(".menu-trigger").click();
    await row("工作主号").getByRole("button", {name: "设置别名", exact:true}).click();
    await aliasInput.fill("取消编辑");
    await aliasInput.press("Escape");
    await row("工作主号").locator(".alias-edit").click();
    check(await aliasInput.inputValue() === "工作主号", "Esc 取消后保留旧别名");
    await aliasInput.fill("");
    await page.getByRole("button", {name: "清除别名"}).click();
    await row(maskedEmail).waitFor();
    check(await row(maskedEmail).isVisible(), "隐藏状态下清除别名仍使用脱敏邮箱");
    await reveal.click();
    await row(fullEmail).waitFor();
    check(await row(fullEmail).locator(".active-badge").isVisible(), "重新显示完整邮箱并保留当前账号状态");
    await page.getByRole("button", {name:"详细视图"}).click();
    await page.reload();
    await settled();
    check(await reveal.isVisible() && await row(maskedEmail).isVisible(), "重启界面不记住显示完整邮箱的选择");
    await page.goto(`${base}/?scenario=vault-issue`);
    await settled();
    check((await row("测试账号 B").innerText()).includes("加密文件缺失") &&
      await row("测试账号 B").locator(".menu-trigger").isDisabled() &&
      await page.evaluate(() => window.__hubTest.state.currentQueries===1 && !window.__hubTest.state.savedQueries),
      "异常保险库记录停止刷新和写操作，其他账号可用");
    await page.goto(`${base}/?scenario=cleanup-query`);
    await settled();
    await row("测试账号 B").getByRole("button",{name:"检查并恢复"}).click();
    await settled();
    check(await page.evaluate(() => window.__hubTest.state.recoveryCalls === 1) &&
      !(await row("测试账号 B").locator(".account-error").count()), "额度查询回写失败先恢复再刷新");
    await row("测试账号 B").locator(".menu-trigger").click();
    await row("测试账号 B").getByRole("button",{name:"删除账号"}).click();
    await page.getByRole("button",{name:"确认删除"}).click();
    await settled(1);
    check((await page.locator(".notice-bar.error").innerText()).includes("已移出账号列表。本机缓存未完全清理"),
      "删除已提交时移除卡片并明确提示后续缓存清理失败");
    await page.goto(`${base}/?scenario=json-import`);
    await settled();
    await page.setViewportSize({ width: 760, height: 600 });
    const adder = page.locator("dialog.account-adder");
    const chooseAdd = () => page.getByRole("button", { name: "添加账号", exact: true }).click();
    const chooseJson = () => adder.getByRole("button", { name: /导入 JSON/ }).click();
    await chooseAdd();
    check(await adder.getByRole("button", {name:/导入当前账号/}).isDisabled() &&
      await page.evaluate(() => !window.__hubTest.state.loginCalls.length), "选择添加方式前不启动登录，当前已保存时禁止重复导入");
    if (process.env.HUB_PREVIEW) await page.screenshot({path: process.env.HUB_PREVIEW + "/add.png"});
    await chooseJson();
    const pickFiles = adder.getByRole("button", {name:/选择或拖入/});
    await page.waitForFunction(() => document.querySelector(".import-drop:enabled"));
    if (process.env.HUB_PREVIEW) await page.screenshot({path: process.env.HUB_PREVIEW + "/paste.png"});
    check(await page.evaluate(() => !window.__hubTest.state.jsonRead.length), "进入导入窗口不会自动读取剪贴板");
    await page.keyboard.press("Control+v");
    await adder.getByText("剪贴板文本").waitFor();
    check(await adder.getByText("c***@example.test").isVisible() &&
      await page.evaluate(() => window.__hubTest.state.jsonRead.join() === "paste" && !window.__hubTest.state.jsonConfirmed.length),
      "Ctrl+V 只触发脱敏预览，未经确认不写入");
    await adder.getByRole("button", {name:"取消"}).click();
    await page.waitForFunction(() => !window.__hubTest.state.jsonOwner);
    await page.keyboard.press("Control+v");
    check(await page.evaluate(() => window.__hubTest.state.jsonRead.length === 1 && !window.__hubTest.state.jsonConfirmed.length), "取消后释放预览并停止监听粘贴");
    await chooseAdd();
    await chooseJson();
    await page.evaluate(() => { window.__hubTest.state.cancelPick = true; });
    await pickFiles.click();
    await page.waitForFunction(() => window.__hubTest.state.jsonRead.length === 2 && document.querySelector(".import-drop:enabled"));
    check(await pickFiles.isVisible(), "文件选择器取消后可继续操作");
    await page.evaluate(() => { window.__hubTest.state.cancelPick = false; });
    await pickFiles.click();
    await adder.getByText("已保存相同授权").waitFor();
    check(await adder.getByRole("checkbox").count() === 3, "多选文件预览排除已保存和损坏项");
    await adder.getByLabel("第 1 份别名").fill("旧预览");
    await adder.getByRole("button", { name: "重新选择" }).click();
    await page.waitForFunction(() => window.__hubTest.state.listeners.get("json-import-drop")?.size === 1);
    await page.evaluate(() => {
      const {state} = window.__hubTest;
      for (const cb of state.listeners.get("json-import-drop")) cb({payload:state.jsonOwner});
    });
    await adder.getByText("已保存相同授权").waitFor();
    await adder.getByRole("checkbox", { name: "导入第 5 份" }).uncheck();
    check(await adder.getByLabel("第 1 份别名").inputValue() === "", "重新选择不会沿用上一批别名");
    await adder.getByLabel("第 1 份别名").fill("  备份一  ");
    await adder.getByLabel("第 4 份别名").fill("备份四");
    check(await page.evaluate(() => window.__hubTest.state.jsonRead.at(-1) === "drop"), "原生拖拽和文件选择复用预览");
    if (process.env.HUB_PREVIEW) await page.screenshot({path: process.env.HUB_PREVIEW + "/review.png"});
    await adder.getByRole("button", {name:"确认导入"}).click();
    await adder.getByText("已导入 1 · 跳过 2 · 失败 2").waitFor();
    check(await page.evaluate(() => window.__hubTest.state.jsonConfirmed.join() === "0,3"), "仅确认已勾选备份，单项失败不回滚已导入账号");
    await adder.getByRole("button", {name:"重试失败项"}).click();
    await adder.getByText("已导入 2 · 跳过 2 · 失败 1").waitFor();
    await adder.getByRole("button", {name:"完成"}).click();
    await settled(4);
    check(await page.evaluate(() => {
      const {state,a} = window.__hubTest;
      return state.active === a && state.jsonConfirmed.join() === "0,3,3" && state.currentQueries === 1 && state.savedQueries === 1;
    }) && (await row("备份一").locator(".quota-heading strong").first().innerText()) === "40%" &&
      await row("备份四").isVisible(), "只重试网络失败项，保留各自别名并直接显示验证额度，不切换或重查旧账号");
    for (const expiredIndex of [0,3]) {
      await page.goto(`${base}/?scenario=expired-import`);
      await settled();
      await chooseAdd();
      await chooseJson();
      await pickFiles.click();
      const owner = await page.evaluate(index => {
        window.__hubTest.state.expiredIndex = index;
        return window.__hubTest.state.jsonOwner;
      },expiredIndex);
      await adder.getByRole("button",{name:"确认导入"}).click();
      await adder.getByText(/预览已失效/).waitFor();
      check((await adder.locator(".import-summary").innerText()).includes(expiredIndex ? "已导入 1" : "尚未导入") &&
        !await adder.getByRole("button",{name:"重试失败项"}).count(), "预览过期后保留已完成结果，不将中断误报为跳过");
      await adder.getByRole("button",{name:"重新选择"}).click();
      await page.waitForFunction(old => window.__hubTest.state.jsonOwner && window.__hubTest.state.jsonOwner!==old,owner);
      await adder.getByRole("button",{name:"粘贴",exact:true}).click();
      await adder.getByText("剪贴板文本").waitFor();
      check(await page.evaluate(index => window.__hubTest.state.jsonConfirmed.join()===(index ? "0":""),expiredIndex),
        "原位重新选择生成新预览，不重放已提交项");
      await adder.getByRole("button",{name:"取消"}).click();
    }
    await page.goto(`${base}/?scenario=stop-import`);
    await settled();
    await chooseAdd();
    await chooseJson();
    await pickFiles.click();
    await adder.getByRole("button", { name: "确认导入" }).click();
    await page.waitForFunction(() => !!window.__hubTest.state.continueImport);
    await adder.getByRole("button", { name: "停止后续导入" }).click();
    await page.keyboard.press("Escape");
    check(await adder.isVisible(), "验证中不因 Esc 中断临时文件清理");
    await page.evaluate(() => window.__hubTest.state.continueImport());
    await adder.getByText("已导入 1 · 跳过 3 · 失败 1").waitFor();
    await adder.getByRole("button", { name: "完成" }).click();
    check(await page.evaluate(() => window.__hubTest.state.jsonConfirmed.join() === "0"), "批次可在当前账号导入后安全停止");
    await page.setViewportSize({ width: 1120, height: 760 });
    await page.goto(`${base}/?scenario=current-import`);
    await settled();
    await chooseAdd();
    await adder.getByRole("button", {name:/导入当前账号/}).click();
    await settled(3);
    check(await page.evaluate(() => window.__hubTest.state.updated === "outside-account"), "新入口可导入尚未保存的当前账号");

    await page.goto(`${base}/?scenario=manual-login`);
    await settled();
    const add = page.getByRole("button", { name: "添加账号", exact: true });
    const login = page.locator('dialog.login-status[aria-labelledby="login-title"]');
    const openLogin = login.getByRole("button", { name: "在浏览器中登录" });
    const copyLogin = login.getByRole("button", { name: "复制登录链接" });
    const environment = page.getByLabel("登录环境", { exact: true });
    const loginBrowser = page.getByLabel("登录浏览器", { exact: true });
    const openWebLogin = async () => {
      await add.click();
      await page.getByRole("button", { name: /官方网页登录/ }).click();
    };
    await openWebLogin();
    await page.waitForFunction(() => window.__hubTest.state.loginRequest);
    const firstId = await page.evaluate(() => window.__hubTest.state.loginRequest);
    check(
      await login.evaluate((el) => el.matches(":modal")) && await openLogin.isDisabled() && await copyLogin.isDisabled(),
      "独立登录弹窗在链接就绪前禁止打开或复制",
    );
    await page.evaluate(() => window.__hubTest.progress(window.__hubTest.state.loginRequest, "ready"));
    await login.getByRole("timer").waitFor();
    check(
      (await environment.inputValue()) === "temp" && (await loginBrowser.inputValue()) === "auto" &&
        await page.evaluate(() => {
          const { loginCalls, browserCalls, copies } = window.__hubTest.state;
          return loginCalls.length === 1 && loginCalls[0].autoClose && !browserCalls.length && !copies.length;
        }),
      "链接就绪不自动打开或复制，默认独立临时配置且结束后自动关闭",
    );
    await copyLogin.click();
    await login.getByText(/登录链接已复制/).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__hubTest.state.copies), [{ requestId: firstId }]);
    await loginBrowser.selectOption("chrome");
    await openLogin.click();
    await login.getByText(/没有找到 Chrome/).waitFor();
    check(await copyLogin.isEnabled(), "浏览器不可用时保留登录并允许复制，无自动降级");
    await loginBrowser.selectOption("edge");
    await openLogin.click();
    await environment.selectOption("default");
    await openLogin.click();
    assert.deepEqual(
      await page.evaluate(() => window.__hubTest.state.browserCalls),
      ["chrome", "edge", "default"].map((browser) => ({ requestId: firstId, browser })),
      "打开登录仅发送请求标识和用户选择的浏览器",
    );
    await page.evaluate(() => window.__hubTest.state.rejectLogin("登录链接已过期，请重新生成链接"));
    await login.getByRole("alert").filter({ hasText: "登录链接已过期" }).waitFor();
    await login.getByRole("button", { name: "重新生成链接" }).click();
    await page.waitForFunction(() => window.__hubTest.state.loginCalls.length === 2);
    await page.evaluate((oldId) => window.__hubTest.progress(oldId, "ready"), firstId);
    check(
      await page.evaluate((oldId) => window.__hubTest.state.loginRequest !== oldId, firstId) && await openLogin.isDisabled(),
      "失败保留弹窗，重试生成新请求并忽略旧链接事件",
    );
    await page.keyboard.press("Escape");
    await login.waitFor({ state: "detached" });
    await settings();
    const settingsPanel = page.getByRole("dialog", { name: "设置" });
    await settingsPanel.getByText("账号与登录", { exact: true }).click();
    check((await environment.inputValue()) === "temp", "单次登录选择不覆盖默认设置");
    await loginBrowser.selectOption("edge");
    const autoClose = settingsPanel.getByRole("checkbox", { name: /自动关闭临时窗口/ });
    const detectChanges = settingsPanel.getByRole("checkbox", { name: /检测 Codex 登录变化/ });
    check(await autoClose.isChecked() && await detectChanges.isChecked(), "默认检测登录变化并自动关闭临时窗口");
    await autoClose.uncheck();
    await detectChanges.uncheck();
    check(await page.evaluate(() => !window.__hubTest.state.diagnosticReads), "打开设置不自动查询诊断");
    await settingsPanel.getByText("诊断与维护", { exact: true }).click();
    const records = settingsPanel.getByRole("list", { name: "最近诊断记录" });
    await records.getByText(/TOKEN_REVOKED/).waitFor();
    check(
      (await records.innerText()).includes("账号 …f0ab12") && !(await records.innerText()).includes("@") &&
        await page.evaluate(() => window.__hubTest.state.diagnosticReads === 1),
      "展开诊断才读取脱敏记录，保留授权错误分类",
    );
    await settingsPanel.getByRole("button", { name: "导出诊断" }).click();
    await settingsPanel.getByText(/test-diagnostics.json/).waitFor();
    await settingsPanel.getByRole("button", { name: "清理临时浏览器" }).click();
    await settingsPanel.getByText(/已清理 2 个/).waitFor();
    await closePanel();
    await page.reload();
    await settled();
    await openWebLogin();
    await page.waitForFunction(() => window.__hubTest.state.loginRequest);
    check(
      (await loginBrowser.inputValue()) === "edge" &&
        await page.evaluate(() => window.__hubTest.state.loginCalls[0].autoClose === false),
      "登录偏好跨重启保留，允许用户手动关闭临时窗口",
    );
    await login.getByRole("button", { name: "取消登录" }).click();
    await login.waitFor({ state: "detached" });
    await settings();
    await settingsPanel.getByText("账号与登录", { exact: true }).click();
    check(!(await detectChanges.isChecked()), "关闭登录检测后设置保留");
    await detectChanges.check();
    await autoClose.check();
    await loginBrowser.selectOption("auto");
    await closePanel();

    for (const scenario of ["cancel-login", "cancel-reauth"]) {
      await page.goto(`${base}/?scenario=${scenario}`);
      await settled();
      if (scenario === "cancel-login") await openWebLogin();
      else {
        await row("测试账号 A").getByRole("button", { name: "测试账号 A 更多操作" }).click();
        await row("测试账号 A")
          .getByRole("button", { name: /重新授权/ })
          .click();
      }
      await page.getByRole("button", { name: "取消登录" }).click();
      await page.waitForFunction(
        () =>
          !document.querySelector(".login-status") &&
          [...document.querySelectorAll(".notice-bar")].some((el) => el.textContent.includes("登录已取消")),
      );
      check(await page.getByRole("button", { name: "添加账号" }).isEnabled(), `${scenario} 取消后解除操作锁定`);
      check(
        await page.evaluate(
          () => window.__hubTest.state.active === window.__hubTest.a && window.__hubTest.state.switchCalls === 0,
        ),
        `${scenario} 保留当前账号`,
      );
      await page.waitForFunction(
        () => ![...document.querySelectorAll(".notice-bar")].some((el) => el.textContent.includes("登录已取消")),
      );
      check(true, `${scenario} 完成提示自动消失`);
    }

    await page.goto(`${base}/?scenario=saving-login`);
    await settled();
    await openWebLogin();
    await page.waitForFunction(() =>
      document.querySelector(".login-status")?.textContent.includes("正在安全保存账号"),
    );
    check(await page.getByRole("button", { name: "取消登录" }).isDisabled(), "提交保存期间禁止取消");
    await page.waitForTimeout(5200);
    check(await page.locator(".login-status").isVisible(), "进行中的登录提示不会被完成提示计时器清除");
    await page.evaluate(() => window.__hubTest.state.resolveLogin());
    await page.waitForFunction(() => !document.querySelector(".login-status"));
    await settled(3);

    check(await page.evaluate(() => {
      const {state,b}=window.__hubTest;
      return state.currentQueries === 1 && state.savedIds.length === 2 && state.savedIds[0] === b && state.savedIds[1].startsWith("ccc");
    }), "新增账号后只查询该账号，旧账号不参与刷新");
    await page.locator(".notice-bar").getByRole("button", {name:"设置别名"}).click();
    await aliasInput.fill("网页新增");
    await aliasInput.press("Enter");
    await row("网页新增").waitFor();
    check(await row("网页新增").isVisible(), "网页登录成功可从提示直接设置新账号别名");

    for (const scenario of ["cleanup-login","cleanup-reauth"]) {
      await page.goto(`${base}/?scenario=${scenario}`);
      await settled();
      if (scenario === "cleanup-login") {
        await openWebLogin();
        await page.waitForFunction(() => !!window.__hubTest.state.resolveLogin);
        await page.evaluate(() => window.__hubTest.state.resolveLogin());
        await row("测试账号 C").waitFor();
      } else {
        await row("测试账号 A").locator(".menu-trigger").click();
        await row("测试账号 A").getByRole("button",{name:/重新授权/}).click();
        await page.locator(".restart-status").waitFor();
      }
      await page.locator(".recovery-status.error").filter({hasText:/已保存/}).waitFor();
      await page.getByRole("button",{name:"重试恢复"}).click();
      await page.waitForFunction(() => window.__hubTest.state.recoveryCalls === 1);
      await settled(scenario==="cleanup-login" ? 3 : 2);
      check(await page.evaluate(() => {
        const s=window.__hubTest.state;
        return s.loginCalls.length+(s.reauthCount||0)===1 && !s.restartCalls;
      }), "保存后清理失败仍刷新列表，重试恢复不会重复登录或重启");
    }
    await page.goto(`${base}/?scenario=startup-recovery`);
    await settled();
    check((await page.locator(".recovery-status").innerText()).includes("请重试恢复"), "启动恢复异常有可操作提示");
    await page.waitForTimeout(5200);
    check(await page.locator(".recovery-status.error").isVisible(), "恢复异常不会定时消失");
    await page.getByRole("button", { name: "重试恢复" }).click();
    await page.waitForFunction(() =>
      document.querySelector(".recovery-status")?.textContent.includes("还原上次有效登录"),
    );
    await settled();
    check(
      await page.evaluate(
        () => window.__hubTest.state.recoveryCalls === 1 && window.__hubTest.state.restartCalls === 0,
      ),
      "恢复重试成功后不会自动重启",
    );
    await page.waitForFunction(() => !document.querySelector(".recovery-status"));
    check(
      await page.getByRole("button", { name: "重新启动 Codex", exact: true }).isVisible(),
      "恢复成功提示自动消失，待重启入口仍保留",
    );
    await page.getByRole("button", { name: "重新启动 Codex", exact: true }).click();
    await page.getByRole("button", { name: "确认重启", exact: true }).click();
    const forceRestart = page.getByRole("button", { name: "强制关闭并重启" });
    await forceRestart.waitFor();
    check(
      await page.evaluate(() => {
        const { restartCalls, restartForce } = window.__hubTest.state;
        return restartCalls === 1 && !restartForce && document.activeElement?.textContent === "取消";
      }),
      "单独重启按错误码识别退出超时，默认聚焦取消",
    );
    await forceRestart.click();
    await page.getByRole("dialog").waitFor({ state: "hidden" });
    check(
      await page.evaluate(() => {
        const { restartCalls, restartForce, switchCalls } = window.__hubTest.state;
        return restartCalls === 2 && restartForce && switchCalls === 0;
      }),
      "确认强制重启不触发账号切换",
    );

    const dialog = page.getByRole("dialog");
    const retryExit = async (action) => {
      const retry = dialog.getByRole("button", { name: "重试正常退出" });
      await retry.waitFor();
      check(
        await dialog.evaluate((panel) => {
          const { left, right, top, bottom } = panel.getBoundingClientRect();
          const buttons = [...panel.querySelectorAll("button")];
          return (
            left >= 0 && right <= innerWidth && top >= 0 && bottom <= innerHeight &&
            panel.scrollWidth <= panel.clientWidth &&
            buttons.every((button) => button.scrollWidth <= button.clientWidth)
          );
        }),
        `最小窗口下${action}的退出超时对话框无溢出`,
      );
      await retry.click();
      await dialog.getByRole("button", { name: "正在重试…" }).waitFor();
      check((await dialog.locator("button:disabled").count()) === 3, `${action}重试期间禁用其他操作`);
      await page.evaluate(() => window.__hubTest.state.releaseExit());
    };
    const confirmSwitch = dialog.getByRole("button", { name: "切换并重启", exact: true });
    const openSwitch = async (scenario) => {
      await page.goto(`${base}/?scenario=${scenario}`);
      await settled();
      await row("测试账号 B").getByRole("button", { name: "切换并重启", exact: true }).click();
    };
    await openSwitch("normal");
    const initialPrompt = await dialog.innerText();
    check(
      initialPrompt.includes("保存工作") &&
        initialPrompt.includes("前台") &&
        !initialPrompt.includes("任务") &&
        (await page.evaluate(() => window.__hubTest.state.switchCalls === 0)),
      "切换前只提醒保存工作，不声称正在执行任务",
    );
    await confirmSwitch.click();
    await page.locator(".restart-status").filter({ hasText: "已检测到 Codex 启动" }).waitFor();
    await settled();
    check(
      !(await dialog.isVisible()) &&
        (await page.evaluate(() => {
          const { state, b } = window.__hubTest;
          return state.active === b && state.switchCalls === 1 && !state.force && !state.recoveryCalls;
        })),
      "桌面端正常退出时一次确认即可完成切换并重启",
    );

    await openSwitch("cleanup-switch");
    await confirmSwitch.click();
    await page.locator(".recovery-status.error").filter({hasText:"已切换"}).waitFor();
    await page.getByRole("button",{name:"重试恢复"}).click();
    await page.waitForFunction(() => window.__hubTest.state.recoveryCalls===1);
    check(await page.evaluate(() => window.__hubTest.state.switchCalls===1 && !window.__hubTest.state.restartCalls),
      "切换已提交但恢复记录未清理时不重复切换或重启");
    await openSwitch("restart-failure");
    await confirmSwitch.click();
    await page.waitForFunction(() =>
      document.querySelector(".restart-status")?.textContent.includes("重启未完成"),
    );
    await settled();
    check(
      await page.evaluate(
        () => window.__hubTest.state.savedQueries === 1 && window.__hubTest.state.currentQueries === 2,
      ),
      "切换完成只刷新目标账号",
    );
    check(
      (await page.locator(".account-row.active h3").innerText()) === "测试账号 B",
      "重启失败仍保留切换成功结果",
    );
    await page.waitForTimeout(5200);
    check(
      (await page.locator(".restart-status").innerText()).includes("重启未完成"),
      "重启失败及重试入口持续保留",
    );
    await page.setViewportSize({ width: 760, height: 600 });
    await page.getByRole("button", { name: "重新启动 Codex", exact: true }).click();
    check(await page.evaluate(() => window.__hubTest.state.restartCalls === 0), "单独重启在确认前不执行");
    await page.getByRole("button", { name: "确认重启", exact: true }).click();
    await retryExit("单独重启");
    await page.waitForFunction(() =>
      document.querySelector(".restart-status")?.textContent.includes("已检测到 Codex 启动"),
    );
    check(
      await page.evaluate(() => {
        const { switchCalls, restartCalls, restartForce } = window.__hubTest.state;
        return switchCalls === 1 && restartCalls === 2 && restartForce === false;
      }),
      "单独重启可重试正常退出，不强关也不重复切换账号",
    );
    await page.waitForFunction(() => !document.querySelector(".restart-status"));
    check(true, "重启成功提示自动消失");

    await openSwitch("retry-exit");
    await dialog.getByRole("checkbox").check();
    await confirmSwitch.click();
    await retryExit("切换账号");
    await page.locator(".restart-status").filter({ hasText: "已检测到 Codex 启动" }).waitFor();
    check(
      await page.evaluate(() => {
        const { state, b } = window.__hubTest;
        return state.active === b && state.switchCalls === 2 && state.force === false && state.offline;
      }),
      "从托盘退出后可重试正常切换，保留目标及离线选择且不强关",
    );

    for (const [code, title, message] of [
      ["desktop_busy", "Codex 仍有活动会话", "请等待当前会话结束。"],
      ["desktop_unavailable", "暂时无法退出 Codex", "Windows 未允许激活 Codex 窗口。请先打开 Codex，再回到账号管理器重试。"],
    ]) {
      for (const switching of [true, false]) {
        const action = switching ? "切换账号" : "单独重启";
        if (switching) {
          await openSwitch("normal");
          await dialog.getByRole("checkbox").check();
        } else {
          await page.goto(`${base}/?scenario=restart-needed`);
          await settled();
          await page.getByRole("button", { name: "重新启动 Codex", exact: true }).click();
        }
        await page.evaluate((error) => { window.__hubTest.state.exitFailure = error; }, { code, message });
        await dialog.getByRole("button", { name: switching ? "切换并重启" : "确认重启", exact: true }).click();
        await dialog.getByRole("heading", { name: title, exact: true }).waitFor();
        const actions = await dialog.getByRole("button").allTextContents();
        check(
          (await dialog.innerText()).includes(message) &&
            actions.length === 2 && actions.includes("取消") && actions.includes("重试正常退出") &&
            !(await page.getByRole("button", { name: /强制关闭|检查并恢复|重试恢复/ }).count()) &&
            (await page.evaluate(() => {
              const { a, state } = window.__hubTest;
              return state.active === a && !state.force && !state.restartForce &&
                !state.recoveryCalls && document.activeElement?.textContent === "取消";
            })),
          `${action}遇到“${title}”时仅允许取消和正常重试`,
        );
        await page.evaluate(() => { window.__hubTest.state.exitFailure = null; });
        await dialog.getByRole("button", { name: "重试正常退出" }).click();
        await page.locator(".restart-status").filter({ hasText: "已检测到 Codex 启动" }).waitFor();
        check(
          await page.evaluate((switching) => {
            const { a, b, state } = window.__hubTest;
            if (state.recoveryCalls) return false;
            return switching
              ? state.active === b && state.switchCalls === 2 && !state.restartCalls && state.force === false && state.offline
              : state.active === a && !state.switchCalls && state.restartCalls === 2 && state.restartForce === false;
          }, switching),
          `${action}在“${title}”解除后重试成功，不强制关闭或恢复`,
        );
      }
    }
    await page.setViewportSize({ width: 1120, height: 760 });

    await page.goto(`${base}/?scenario=readonly`);
    await page.getByRole("alert").filter({ hasText: "keyring" }).waitFor();
    check(await page.getByRole("button", { name: "添加账号" }).isDisabled(), "其他认证存储下禁止写入");
    check(
      await page.evaluate(() => window.__hubTest.state.currentQueries + window.__hubTest.state.savedQueries === 0),
      "只读模式不触发凭据查询",
    );
    await page.goto(`${base}/?scenario=pending`);
    await settled();
    check(
      (await row("测试账号 B").innerText()).includes("身份待核验") &&
        (await row("测试账号 B").getByRole("button", { name: "切换并重启" }).count()) === 0,
      "旧账号身份不明时禁止切换",
    );

    await openSwitch("close-timeout");
    await confirmSwitch.click();
    const forceSwitch = dialog.getByRole("button", { name: "强制关闭并切换" });
    await forceSwitch.waitFor();
    const timeoutPrompt = await dialog.innerText();
    check(
      timeoutPrompt.includes("托盘") && timeoutPrompt.includes("未保存") && !timeoutPrompt.includes("任务"),
      "桌面端未退出时提示从托盘退出及强关风险，不推断任务状态",
    );
    await page.keyboard.press("Enter");
    await dialog.waitFor({ state: "hidden" });
    check(
      await page.evaluate(() => {
        const { state, a } = window.__hubTest;
        return state.active === a && state.switchCalls === 1 && !state.force && !state.recoveryCalls;
      }),
      "正常退出超时默认回车取消，保留账号且不自动强关或恢复",
    );
    await row("测试账号 B").getByRole("button", { name: "切换并重启" }).click();
    await dialog.getByRole("checkbox").check();
    await confirmSwitch.click();
    await forceSwitch.click();
    await page.waitForFunction(() => window.__hubTest.state.active === window.__hubTest.b);
    check(
      await page.evaluate(() => {
        const { switchCalls, force, offline } = window.__hubTest.state;
        return switchCalls === 3 && force && offline;
      }),
      "二次明确确认后才发送强制关闭，保留离线选择",
    );

    const recover = page.getByRole("button", { name: "检查并恢复", exact: true });
    await openSwitch("desktop-pid");
    await confirmSwitch.click();
    await forceSwitch.click();
    const pidNotice = page.locator(".notice-bar.error").filter({ hasText: "PID 4321" });
    await pidNotice.waitFor();
    check((await recover.count()) === 0, "桌面进程 PID 报错不引导执行认证恢复");
    await pidNotice.getByRole("button", { name: "关闭提示" }).click();
    check(
      !(await pidNotice.isVisible()) &&
        (await page.evaluate(() => {
          const { state, a } = window.__hubTest;
          return state.active === a && state.switchCalls === 2 && !state.recoveryCalls;
        })),
      "关闭错误提示不继续切换且不恢复",
    );
    await openSwitch("switch-recovery");
    await confirmSwitch.click();
    await recover.click();
    await page.locator(".recovery-status").waitFor();
    await settled();
    check(
      (await page.getByRole("button", { name: /检查并恢复|重试恢复/ }).count()) === 0 &&
        (await page.evaluate(() => {
          const { state, a } = window.__hubTest;
          return state.active === a && state.recoveryCalls === 1 && state.switchCalls === 1 && !state.restartCalls;
        })),
      "明确需要恢复时提供入口，恢复后不自动重试切换或重启",
    );
  }
  await page.goto(`${base}/?scenario=online-subscription`);
  await settled();
  await otherDate.locator(".subscription-state", { hasText: "付款待处理" }).waitFor();
  check(
    (await currentDate.innerText()).includes("剩 4 天") &&
      (await currentDate.locator(".subscription-state").innerText()).includes("已关闭续费") &&
      (await page.evaluate(() => {
        const { state, b } = window.__hubTest;
        return state.subscriptionQueries.length === 1 && state.subscriptionQueries[0] === b;
      })),
    "启动时优先使用新鲜的在线记录，仅补查缺少记录的账号",
  );
  await capture("online-subscription");
  await page.setViewportSize({ width: 760, height: 600 });
  check(
    (await otherDate.innerText()).includes("宽限期至") && (await otherDate.innerText()).includes("剩 2 天") &&
      (await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth &&
        [...document.querySelectorAll(".subscription-date")].every((el) => el.scrollWidth <= el.clientWidth))),
    "宽限期按独立截止时间计算，最小窗口可展示订阅状态",
  );
  await otherDate.click();
  const onlineRecord = subscriptionPanel.locator(".subscription-record");
  const graceDetails = await onlineRecord.innerText();
  check(
    ["宽限期至", "本期截止时间", "付款待处理", "自动续费"].every((s) => graceDetails.includes(s)) &&
      new Set(graceDetails.match(/\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC[+-]\d\d:\d\d/g)).size === 2,
    "宽限期详情区分原截止时间、付款状态和续费设置",
  );
  check(await subscriptionPanel.evaluate((el) => el.scrollWidth <= el.clientWidth), "最小窗口下宽限期详情无横向溢出");
  await capture("subscription-grace");
  await closePanel();
  await settings();
  const autoSubscriptions = page.getByRole("dialog").getByRole("checkbox", { name: /自动查询订阅/ });
  await autoSubscriptions.uncheck();
  await closePanel();
  await page.reload();
  await settled();
  check(
    (await otherDate.locator(".subscription-source").innerText()) === "本地" &&
      (await page.evaluate(() => window.__hubTest.state.subscriptionQueries.length === 0)),
    "关闭自动查询订阅后重启不发请求，缺少在线记录时显示本地日期",
  );
  await currentDate.click();
  const refreshSubscription = subscriptionPanel.getByRole("button", { name: "刷新订阅" });
  await refreshSubscription.click();
  await onlineRecord.filter({ hasText: "自动续费" }).waitFor();
  await closePanel();
  check(
    (await currentDate.locator(".subscription-source").innerText()) === "在线" &&
      (await currentDate.innerText()).includes("剩 7 天") &&
      (await currentDate.locator(".subscription-state").textContent()) === "自动续费" &&
      (await page.evaluate(() => {
        const { state, a } = window.__hubTest;
        return state.subscriptionQueries.length === 1 && state.subscriptionQueries[0] === a;
      })),
    "关闭自动查询仍能单独手动刷新订阅日期和续费状态",
  );
  await settings();
  await autoSubscriptions.check();
  await closePanel();
  await otherDate.locator(".subscription-state", { hasText: "付款待处理" }).waitFor();
  await currentDate.click();
  const manualDate = new Date(Date.now() + 30 * 86_400_000).toISOString().slice(0, 10);
  await subscriptionPanel.getByLabel("手动记录截止日期").fill(manualDate);
  await subscriptionPanel.getByRole("button", { name: "保存日期" }).click();
  check((await currentDate.innerText()).includes(manualDate), "手动日期优先于在线记录");
  await currentDate.click();
  await subscriptionPanel.getByRole("button", { name: "恢复自动读取" }).click();
  check((await currentDate.innerText()).includes("剩 7 天"), "清除手动日期后恢复最近在线结果");
  await page.evaluate(() => { window.__hubTest.state.subscriptionFailed = true; });
  await currentDate.click();
  await refreshSubscription.click();
  await subscriptionPanel.getByRole("alert").filter({ hasText: "暂时无法获取订阅信息" }).waitFor();
  await closePanel();
  check(
    (await currentDate.locator(".subscription-source").innerText()) === "缓存" &&
      (await currentDate.innerText()).includes("剩 7 天") &&
      (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
    "订阅刷新失败保留上次在线结果，额度仍可用",
  );
  await row("测试账号 B").getByRole("button", { name: "切换并重启", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "切换并重启", exact: true }).click();
  await page.locator(".account-row.active h3").filter({ hasText: "测试账号 B" }).waitFor();
  await page.waitForFunction(() => window.__hubTest.state.currentQueries > 1);
  await settled();
  check(
    (await row("测试账号 B").locator(".quota-heading strong").first().innerText()) === "40%" &&
      (await page.evaluate(() => window.__hubTest.state.switchCalls === 1)),
    "订阅服务不可用不影响切换和目标账号额度查询",
  );
  await page.setViewportSize({ width: 1120, height: 760 });
  await page.goto(`${base}/?scenario=depleted`);
  await settled(4);
  const emptyTracks = page.locator(".quota-track.empty");
  check(await emptyTracks.count() === 4 && await emptyTracks.evaluateAll(tracks => tracks.every(track => {
    const block = track.closest(".quota-block");
    return block.querySelector("strong").textContent === "0%" && block.querySelector(".quota-time").textContent.includes("后重置")
      && track.firstElementChild.style.width === "0%" && getComputedStyle(track).backgroundColor !==
        getComputedStyle(document.querySelector(".quota-track:not(.empty)")).backgroundColor;
  })), "周额度、短期额度或双窗口耗尽时保留 0%、浅红空轨和重置时间");
  check(await row("测试账号 C").locator(".quota-heading strong").last().innerText() === "61%" &&
    !await page.locator(".quota-reason, .group-title, .account-error").count(), "耗尽窗口不重复报错，其他窗口保持原值");
  const sameHeight = () => page.locator(".account-row").evaluateAll(rows => new Set(rows.map(row => row.offsetHeight)).size === 1);
  check(await sameHeight(), "详细视图耗尽卡片与正常卡片等高");
  await capture("quota-detail");
  await page.getByRole("button", { name: "紧凑列表" }).click();
  await page.setViewportSize({ width: 1440, height: 720 });
  check(await sameHeight(), "紧凑列表耗尽卡片与正常卡片等高");
  await capture("quota-compact");
  await page.setViewportSize({ width: 760, height: 600 });
  await capture("quota-narrow");
  check(await sameHeight() && await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
    "最小宽度下单周与双窗口耗尽卡片等高且无横向溢出");
  await page.getByRole("button", { name: "详细视图" }).click();
  await page.setViewportSize({ width: 1120, height: 760 });
  await page.goto(`${base}/?scenario=groups`);
  await settled();
  const current = row("测试账号 A");
  check((await currentDate.innerText()).includes("订阅日期未提供"), "缺少订阅字段不使用额度重置时间推算");
  check((await current.innerText()).includes("研发空间"), "显示工作区名称");
  check(
    (await current.locator(".quota-group").first().locator(".quota-block").count()) === 1,
    "单窗口不会展示虚构的第二组",
  );
  await current.locator("summary").click();
  const detail = await current.locator("details").innerText();
  check(
    ["example-model", "模型专属", "0%", "已达到使用上限", "1 周剩余"].every((x) => detail.includes(x)),
    "附加模型额度、周窗口及受限原因",
  );
  await page.waitForFunction(() => window.__hubTest.state.tray?.quota.includes("70%"));
  check(await page.evaluate(() => !window.__hubTest.state.tray.quota.includes("缓存")), "托盘同步实时剩余额度");
  await page.getByRole("button", { name: "运行诊断" }).click();
  await page.getByText("隔离握手通过").waitFor();
  check((await page.getByRole("dialog").innerText()).includes("工作区已核对"), "诊断显示握手和服务端身份核验");
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").waitFor({ state: "hidden" });
  await settings();
  const toggle = page.getByRole("dialog").getByRole("checkbox", { name: /额度提醒/ });
  check(!(await toggle.isChecked()), "通知默认关闭");
  await toggle.check();
  await closePanel();
  const sync = async (level, allowed) => {
    await page.evaluate(
      ([n, v]) => {
        window.__hubTest.state.level = n;
        window.__hubTest.state.allowed = v;
      },
      [level, allowed],
    );
    await page.getByRole("button", { name: /刷新全部/ }).click();
    await settled();
  };
  await sync(10.4, true);
  check((await current.locator(".quota-heading strong").first().innerText()) === "10.4%", "阈值附近显示准确的剩余比例");
  await page.evaluate(() => { window.__hubTest.state.modelOnly = true; });
  await sync(5, true);
  check((await current.innerText()).includes("未提供默认额度") && (await current.innerText()).includes("上次查询") &&
    await page.evaluate(() => !window.__hubTest.state.notifications.length && window.__hubTest.state.tray.quota.includes("默认额度待同步")),
    "仅专属组保留展示，托盘和提醒不借用模型比例，重置券注明上次查询");
  await page.getByRole("button", {name:/低额度/}).click();
  check(!await current.count(), "专属模型低额度不会进入常规低额筛选");
  await page.getByRole("button",{name:"清除筛选"}).click();
  await page.evaluate(() => { window.__hubTest.state.modelOnly = false; });
  await sync(10, true);
  await sync(8, true);
  await sync(0, false);
  check(!await current.locator(":scope > .quota-group .quota-reason, :scope > p.quota-reason").count(), "只有常规额度不可用信号时，0% 不重复提示");
  await sync(90, false);
  const mainReason = current.locator(":scope > .quota-group .quota-reason");
  check(await mainReason.innerText() === "额度受限", "仍有剩余额度但服务端限制时保留一条提示");
  check(
    await page.evaluate(() => window.__hubTest.state.notifications.join(",") === "low,blocked"),
    "低额度只提醒一次，比例上升不误报恢复",
  );
  await sync(90, true);
  await page.waitForFunction(() => window.__hubTest.state.notifications.includes("recovered"));
  check(
    await page.evaluate(() => window.__hubTest.state.notifications.length === 3),
    "仅服务端明确恢复时发送恢复通知",
  );
  await page.setViewportSize({ width: 760, height: 600 });
  check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "最小窗口宽度下无横向溢出");
  await settings();
  await toggle.uncheck();
  const tracking = page.getByRole("dialog").getByRole("checkbox", { name: /记录额度历史/ });
  check(
    !(await tracking.isChecked()) && !(await page.evaluate(() => localStorage.getItem("hub-history"))),
    "默认不记录历史",
  );
  await tracking.check();
  await closePanel();
  await sync(30, true);
  await page.evaluate(() => window.__hubTest.advance(6 * 60000));
  await sync(20, true);
  await page.getByRole("button", { name: "额度趋势" }).click();
  await page.getByText(/共 2 次采样/).waitFor();
  check(
    await page
      .locator(".legend")
      .innerText()
      .then((x) => x.includes("20%")),
    "趋势显示当前采样",
  );
  await page.getByRole("slider").focus();
  await page.keyboard.press("Home");
  check((await page.locator(".legend").innerText()).includes("30%"), "可回看前一次采样");
  await capture("trend");
  await closePanel();
  const search = page.getByRole("searchbox");
  await search.fill("研发空间");
  check((await page.locator(".account-row").count()) === 1, "工作区名称搜索");
  await search.fill("");
  await page.getByLabel("排序方式").selectOption("remaining");
  check((await page.locator(".account-row h3").first().innerText()) === "测试账号 B", "按剩余额度排序");
  await current.getByRole("button", { name: /更多操作/ }).click();
  await page.getByRole("button", { name: "设置分组" }).click();
  await page.getByPlaceholder("输入分组名称").fill("项目组");
  await page.getByRole("button", { name: "保存分组" }).click();
  await page.getByRole("button", { name: /项目组/ }).click();
  check((await page.locator(".account-row").count()) === 1, "分组筛选");
  await page.reload();
  await settled();
  check((await page.locator(".group-label").innerText()) === "项目组", "账号分组重启后保留");
  await page.getByRole("button", { name: /项目组/ }).click();
  await page.getByRole("button", { name: "管理分组" }).click();
  await page.getByRole("button", { name: "移除分组" }).click();
  await page.getByRole("button", { name: "确认移除" }).click();
  check(
    (await page.locator(".account-row").count()) === 2 && !(await page.locator(".group-label").count()),
    "移除分组不删除账号",
  );
  await settings();
  await tracking.uncheck();
  await page.getByRole("button", { name: "清空历史" }).click();
  await page.getByRole("button", { name: "确认清空" }).click();
  await closePanel();
  check(await page.evaluate(() => !localStorage.getItem("hub-history")), "关闭记录后清空所有历史");
  await page.setViewportSize({ width: 1120, height: 760 });
  await current.locator("summary").click();
  await capture("expanded");
  await page.getByRole("button", { name: "切换到深色模式" }).click();
  await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
  await page.waitForTimeout(250);
  check(await page.evaluate(() => {
    const foreground = getComputedStyle(document.querySelector(".account-title h3")).color;
    const background = getComputedStyle(document.querySelector(".account-row")).backgroundColor;
    const luminance = value => value.match(/\d+/g).slice(0,3).reduce((sum, channel, i) => {
      const v = Number(channel)/255;
      return sum + [0.2126,0.7152,0.0722][i] * (v<=0.04045 ? v/12.92 : ((v+0.055)/1.055)**2.4);
    },0);
    return (luminance(foreground)+0.05)/(luminance(background)+0.05) >= 4.5;
  }),"深色模式账号标题保持可读对比度");
  await capture("dark");
  await page.evaluate(() => { window.__hubTest.state.reason = "workspace_owner_credits_depleted"; });
  await sync(0, false);
  check(await mainReason.innerText() === "工作区点数已用尽", "工作区点数限制在 0% 时仍有具体原因");
  await page.evaluate(() => {
    window.__hubTest.state.reason = "rate_limit_reached";
    window.__hubTest.state.spend = true;
  });
  await sync(0, false);
  check(await mainReason.innerText() === "已达到支出上限", "支出限制不会被通用上限提示覆盖");
  await page.goto(`${base}/?scenario=depleted`);
  await settled(4);
  check(await page.evaluate(() => document.documentElement.dataset.theme === "dark"), "已有深色偏好跨启动保留");
  await capture("quota-dark");
  await settings();
  await page.getByRole("dialog").getByRole("combobox", { name: /外观/ }).selectOption("light");
  await page.reload();
  await settled(4);
  check(await page.evaluate(() => document.documentElement.dataset.theme === "light" &&
    localStorage.getItem("codex-account-hub-theme-choice") === "light"), "设置中主动选择日间模式后跨启动保留");

  const hour = 60 * 60_000;
  const tickUpdates = async (ms) => {
    await page.evaluate((ms) => {
      window.__hubTest.advance(ms);
      window.__hubTest.emit("background-refresh-clock");
    }, ms);
    // Let React apply any effects before testing that no dialog was opened.
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  };
  const checks = () => page.evaluate(() => window.__hubTest.state.updateChecks);
  const freshInstall = async () => {
    await page.evaluate(() => localStorage.clear());
    await page.reload();
    await settled();
  };
  const holdCheck = async (ms) => {
    await page.evaluate(() => { window.__hubTest.state.deferUpdate = true; });
    await tickUpdates(ms);
    await page.waitForFunction(() => !!window.__hubTest.state.finishUpdateCheck);
  };
  const enableChecks = page.getByRole("button", { name: "开启自动检查", exact: true });
  await page.evaluate(() => {
    localStorage.clear();
    localStorage.setItem("codex-account-hub-auto-refresh", "0");
  });
  await page.goto(`${base}/?scenario=updates`);
  await settled();
  await tickUpdates(10_000);
  check(await enableChecks.isVisible() && await checks() === 0, "旧版升级先询问，做出选择前不访问更新服务");
  await capture("update-consent");
  await page.getByRole("button", { name: "仅手动检查", exact: true }).click();
  await page.reload();
  await settled();
  await tickUpdates(25 * hour);
  check(!await enableChecks.count() && await checks() === 0, "仅手动检查跨重启保留，不重复询问或定时检查");
  await page.evaluate(() => localStorage.removeItem("hub-update-auto"));
  await page.reload();
  await settled();
  await tickUpdates(10_000);
  await enableChecks.click();
  await updateDialog.waitFor();
  check(await checks() === 1, "旧用户明确开启后开始自动检查");
  await updateDialog.getByRole("button", { name: "稍后提醒" }).click();
  await tickUpdates(23 * hour);
  await settled();
  check(await checks() === 1 && !await updateDialog.count(), "稍后提醒会推迟本版通知");
  await tickUpdates(2 * hour);
  await updateDialog.waitFor();
  check(await checks() === 2, "稍后提醒到期可重新提示同一版本");

  // Start with a clean profile. Finish an in-flight automatic check during a switch prompt.
  await freshInstall();
  check(!await enableChecks.count() && await checks() === 0, "新安装启动时不立即检查更新");
  await holdCheck(10_000);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await row("测试账号 B").getByRole("button", { name: "切换并重启" }).click();
  await page.evaluate(() => window.__hubTest.state.finishUpdateCheck());
  await page.locator(".update-dot").waitFor({ state: "attached" });
  check(await hint.isVisible() && !await updateDialog.count() && await checks() === 1,
    "重复触发仅检查一次，新版提示不会覆盖切换确认");
  await page.keyboard.press("Escape");
  await updateDialog.waitFor();
  await checkReleaseNotes("自动提醒");
  check(await page.evaluate(() => !window.__hubTest.state.updateInstalls.length && !window.__hubTest.state.switchCalls),
    "返回空闲看板自动展示更新说明，确认前没有下载或切换");
  await capture("update-automatic");
  await page.keyboard.press("Escape");
  await updateDialog.waitFor({ state: "hidden" });
  await tickUpdates(23 * hour);
  await settled();
  check(await checks() === 1 && !await updateDialog.count() && await page.locator(".update-dot").isVisible(),
    "Esc 稍后提醒保留红点，24 小时内不重复检查或弹窗");
  await settings();
  check(await autoUpdate.isChecked(), "新安装默认开启自动检查更新");
  await capture("update-settings");
  await page.getByRole("button", { name: "查看详情", exact: true }).click();
  await updateDialog.getByRole("button", { name: "跳过此版本" }).click();
  await checkUpdate.click();
  await updateDialog.waitFor();
  check(await checks() >= 2, "主动检查仍可查看刚刚跳过的版本");
  await updateDialog.getByRole("button", { name: "暂不更新" }).click();
  await closePanel();
  await page.reload();
  await settled();
  await tickUpdates(10_000);
  check(await checks() === 0 && !await updateDialog.count(), "重启后沿用上次检查时间");
  await tickUpdates(25 * hour);
  await settled();
  check(await checks() === 1 && !await updateDialog.count(), "一天后检查，跳过的版本不再自动弹窗");
  await page.evaluate(() => {
    window.__hubTest.state.offer.version = "1.4.5";
    window.__hubTest.state.offer.notes = [
      "1. 查看[说明](https://example.invalid/notes)",
      "2. 预览![图片](https://example.invalid/image.png)",
      "",
      "<button>安装</button><img src='https://example.invalid/raw.png'>",
    ].join("\n");
    Object.defineProperty(document, "hasFocus", { value: () => false, configurable: true });
    window.dispatchEvent(new Event("blur"));
  });
  await tickUpdates(25 * hour);
  await settled();
  const nextUpdate = page.getByRole("dialog", { name: "发现新版本 v1.4.5" });
  check(await checks() === 2 && !await nextUpdate.count(), "窗口失焦后后台检查不弹窗");
  await page.evaluate(() => {
    delete document.hasFocus;
    window.dispatchEvent(new Event("focus"));
  });
  await nextUpdate.waitFor();
  const nextNotes = nextUpdate.locator(".update-notes");
  check(await nextNotes.locator("ol > li").count() === 2 &&
    (await nextNotes.locator("ol").textContent()) === "查看说明预览图片" &&
    !await nextNotes.locator("a[href], img, button").count(),
    "更新说明保留有序列表，不生成外链、图片或原始 HTML 控件");
  check(await checks() === 2, "回到前台可提醒下一个版本，不重复请求");
  await tickUpdates(25 * hour);
  check(await checks() === 2, "弹窗打开期间不替换用户准备安装的版本");

  await freshInstall();
  await page.evaluate(() => { window.__hubTest.state.updateError = "模拟更新服务不可用"; });
  await tickUpdates(10_000);
  await settings();
  check(await checks() === 1 && !await updateDialog.count() && !await page.getByText("模拟更新服务不可用").count(),
    "自动检查失败不弹窗，也不在设置里显示后台错误");
  await closePanel();
  await tickUpdates(55 * 60_000);
  await settled();
  check(await checks() === 1, "自动检查失败后一小时内不反复请求");
  await page.evaluate(() => { window.__hubTest.state.updateError = null; });
  await holdCheck(6 * 60_000);
  await settings();
  await checkUpdate.click();
  await page.evaluate(() => window.__hubTest.state.finishUpdateCheck());
  await updateDialog.waitFor();
  check(await checks() === 2, "一小时后自动重试，手动检查合并到正在进行的同一请求");
  await updateDialog.getByRole("button", { name: "关闭", exact: true }).click();
  await closePanel();

  await freshInstall();
  await holdCheck(10_000);
  await settings();
  await checkUpdate.click();
  await closePanel();
  await page.evaluate(() => window.__hubTest.state.finishUpdateCheck());
  await page.locator(".update-dot").waitFor();
  await tickUpdates(10_000);
  await page.waitForTimeout(750);
  check(await checks() === 1 && !await updateDialog.count(), "手动检查中关闭设置，只显示红点，不重发请求或弹窗");

  await freshInstall();
  await holdCheck(10_000);
  await settings();
  await autoUpdate.uncheck();
  await closePanel();
  await page.evaluate(() => window.__hubTest.state.finishUpdateCheck());
  await tickUpdates(25 * hour);
  await settled();
  check(await checks() === 1 && !await updateDialog.count(),
    "检查中关闭自动检查，迟到的结果不打断用户，次日不再自动检查");
  await checkHud({ page, base, settings, closePanel, settled, capture, check });
  assert.deepEqual(errors, [], "浏览器没有未捕获异常");
} finally {
  await browser?.close();
  await new Promise((resolve) => server.close(resolve));
}
