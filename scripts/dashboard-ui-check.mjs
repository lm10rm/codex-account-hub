import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { createServer } from "node:http";
import { build } from "vite";

// Browser integration tests use a virtual IPC adapter; no Tauri process or real account is accessed.
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const fixtures = `
const a = 'aaaaaaaaaaaaaaaaaaaaaaaa', b = 'bbbbbbbbbbbbbbbbbbbbbbbb';
const scenario = new URLSearchParams(location.search).get('scenario');
const originalNow = Date.now;
let offset = 0;
Date.now = () => originalNow() + offset;
export const state = { notifications: [], currentBackground:false, savedBackground:false, level:70, allowed:true, active: scenario === 'recovery' ? null : a, failure: scenario === 'auth-error' ? 'authentication_required' : scenario === 'stale' ? 'network' : scenario === 'recovery' ? 'local_io' : null, listeners: new Map(), mismatch: false, currentQueries: 0, savedQueries: 0, listCalls: 0, pendingLogin: null, renewed: false, switchCalls: 0, restartCalls: 0, recoveryCalls: 0 };
export function progress(requestId, phase) {
  for (const callback of state.listeners.get('login-progress') || []) callback({ payload: { requestId, phase } });
}
export async function login(args) {
  state.loginRequest = args.requestId;
  progress(args.requestId, scenario === 'saving-login' ? 'saving' : 'waiting');
  await new Promise((resolve, reject) => { state.resolveLogin = resolve; state.rejectLogin = reject; });
}
export const accounts = [
  { id: a, label: '测试账号 A', email: 'a***@example.com', planType: 'plus', importedAt: 1 },
  { id: b, label: '测试账号 B', email: 'b***@example.com', planType: 'plus', importedAt: 1 },
];
export function snapshot(id, old = false) {
  return { accountId: id, account: { accountType: 'chatgpt', email: id === a ? 'a***@example.com' : 'b***@example.com', planType: 'plus' },
    primary: { usedPercent: id === a ? state.renewed ? 10 : 30 : 60, remainingPercent: id === a ? state.renewed ? 90 : 70 : 40, windowDurationMins: 300, resetsAt: Math.floor(Date.now() / 1000) + 3600 },
    secondary: null, rateLimitReachedType: null, resetCreditsAvailable: 2, capturedAt: Math.floor(Date.now() / 1000) - (old ? 1900 : 0) };
}
window.__hubTest = { a, b, state, advance: ms => offset += ms, emit: event => { for (const callback of state.listeners.get(event) || []) callback({}); } };
`;
const core = `
import { state, accounts, snapshot, login } from 'virtual:hub-fixtures';
export async function invoke(command, args = {}) {
  const scenario = new URLSearchParams(location.search).get('scenario');
  switch (command) {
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
    case 'add_account_with_login': await login(args); return accounts[0];
    case 'list_saved_accounts':
      state.listCalls++;
      if (state.pendingLogin) await state.pendingLogin;
      return { accounts: accounts.map(a => ({ ...a, identityPending: scenario === "pending" && a.id !== state.active, isActive: a.id === state.active })), currentAccountId: state.active, access: { mode: scenario === 'readonly' ? 'keyring' : 'file', reason: scenario === 'readonly' ? '只读模式' : null } };
    case 'discover_runtime': return { codexPath: 'fixture', codexHome: 'fixture', codexVersion: 'fixture', source: '桌面安装包', canLogin: true };
    case 'load_usage_cache': return new URLSearchParams(location.search).get('scenario') === 'stale' ? { [accounts[0].id]: snapshot(accounts[0].id, true) } : {};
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
          {id:'codex',primary:snap.primary,secondary:null},
          {id:'special',name:'模型专属',model:'example-model',secondary:{...snap.primary,remainingPercent:0,windowDurationMins:10080},reason:'rate_limit_reached'},
        ];
        return snap;
      }
      return snapshot(state.active);
    case 'query_saved_usage':
      state.savedQueries++; state.savedBackground=args.background;
      await new Promise(resolve => setTimeout(resolve, 50));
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
      return { account: accounts.find(a => a.id === args.accountId), currentAuthUpdated: args.accountId === state.active };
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
        restartRequested: args.restartCodex, restartSucceeded: args.restartCodex && scenario !== 'restart-failure',
        codexWasRunning: args.restartCodex, processesClosed: args.restartCodex ? 2 : 0,
        restartWarning: scenario === 'restart-failure' ? '未检测到 Codex 启动' : null,
      };
    case 'update_tray_current_account': state.tray=args; return;
    case 'notify_quota': state.notifications.push(args.kind); return;
    case 'open_release_page': state.opened=true; return;
    case 'diagnose_environment': return {version:'1.0.2',cli:'fixture',source:'桌面安装包',login:true,handshake:true,desktop:true,mode:'file',reason:null,pending:0,concurrency:3};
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
  build: { write: false, minify: false },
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
  let updates = 0;
  await page.route("https://api.github.com/repos/lm10rm/codex-account-hub/releases/latest", async (route) => {
    updates++;
    await route.fulfill({
      headers: { "Access-Control-Allow-Origin": "*" },
      json: { tag_name: "v2.0.0", draft: false, prerelease: false },
    });
  });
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
  const settled = async () => {
    await page.waitForFunction(
      () =>
        document.querySelectorAll(".account-row").length === 2 &&
        !document.querySelector(".sync-state.loading") &&
        !document.querySelector(".spin"),
    );
  };
  const check = (condition, message) => {
    assert.ok(condition, message);
    console.log(`PASS ${message}`);
  };

  await page.goto(base, { waitUntil: "commit" });
  await settled();
  const settings = async () => page.getByRole("button", { name: "设置", exact: true }).click();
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
  check(updates === 0, "打开设置不会自动联网检查更新");
  await page.getByRole("button", { name: "检查更新" }).click();
  await page.getByText(/发现新版本 v2.0.0/).waitFor();
  check(updates === 1 && !(await page.evaluate(() => window.__hubTest.state.opened)), "手动检查更新不会自动跳转");
  await page.getByRole("button", { name: /前往 GitHub/ }).click();
  check(await page.evaluate(() => window.__hubTest.state.opened), "只通过固定发布页命令打开更新");
  await closePanel();
  check(
    (await row("测试账号 A").locator(".quota-heading strong").first().innerText()) === "70%",
    "当前账号额度正确",
  );

  const capture = async (name) => {
    if (process.env.HUB_PREVIEW)
      await page.screenshot({ path: process.env.HUB_PREVIEW + "/" + name + ".png", fullPage: true });
  };
  await capture("detail");
  await page.getByRole("button", { name: "紧凑列表" }).click();
  await page.setViewportSize({ width: 760, height: 600 });
  await capture("compact");
  check(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth && !!document.querySelector(".compact"),
    ),
    "紧凑视图适应最小宽度",
  );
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
    for (const scenario of ["cancel-login", "cancel-reauth"]) {
      await page.goto(`${base}/?scenario=${scenario}`);
      await settled();
      if (scenario === "cancel-login") await page.getByRole("button", { name: "添加账号" }).click();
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
    await page.getByRole("button", { name: "添加账号" }).click();
    await page.waitForFunction(() =>
      document.querySelector(".login-status")?.textContent.includes("正在安全保存账号"),
    );
    check(await page.getByRole("button", { name: "取消登录" }).isDisabled(), "提交保存期间禁止取消");
    await page.waitForTimeout(5200);
    check(await page.locator(".login-status").isVisible(), "进行中的登录提示不会被完成提示计时器清除");
    await page.evaluate(() => window.__hubTest.state.resolveLogin());
    await page.waitForFunction(() => !document.querySelector(".login-status"));
    await settled();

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
      ["desktop_unavailable", "暂时无法退出 Codex", "无法确认桌面端状态。"],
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
  await page.goto(`${base}/?scenario=groups`);
  await settled();
  const current = row("测试账号 A");
  check((await current.innerText()).includes("研发空间"), "显示工作区名称");
  check(
    (await current.locator(".quota-group").first().locator(".quota-block").count()) === 1,
    "单窗口不会展示虚构的第二组",
  );
  await current.locator("summary").click();
  const detail = await current.locator("details").innerText();
  check(
    ["example-model", "模型专属", "0%", "已达到使用上限", "1 周额度"].every((x) => detail.includes(x)),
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
  await sync(10, true);
  await sync(8, true);
  await sync(0, false);
  await sync(90, false);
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
  assert.deepEqual(errors, [], "浏览器没有未捕获异常");
} finally {
  await browser?.close();
  await new Promise((resolve) => server.close(resolve));
}
