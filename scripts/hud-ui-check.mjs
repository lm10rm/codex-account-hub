// Shares the dashboard's virtual IPC. No Tauri process, account files or live services.
export async function checkHud({ page, base, settings, closePanel, settled, capture, check }) {
  await page.goto(base + "/?scenario=aliases");
  await settled();
  await settings();
  await page.locator(".hud-settings summary").click();
  const enable = page.getByRole("checkbox", { name: "关闭主窗口时显示悬浮窗" });
  await page.waitForFunction(() => window.__hubTest.state.published?.status === "ready");
  check(await enable.isChecked() && !await page.locator(".hud-guide").count(),
    "默认开启悬浮窗，主窗口中不出现使用引导");
  await enable.uncheck();
  await page.reload();
  await settled();
  await page.getByRole("button", { name: "显示完整邮箱" }).click();
  await settings();
  await page.locator(".hud-settings summary").click();
  check(!await enable.isChecked() && await page.evaluate(() => !window.__hubTest.state.published),
    "手动关闭后重启仍保留选择，不推送账号摘要");
  await enable.check();
  await page.waitForFunction(() => window.__hubTest.state.published?.status === "ready");
  check(await page.evaluate(() => {
    const { published, currentQueries, savedQueries } = window.__hubTest.state;
    return published.label === "a***@example.com" && !JSON.stringify(published).includes("alice.work") &&
      !("accountId" in published) && currentQueries === 1 && savedQueries === 1;
  }), "开启悬浮窗直接沿用看板结果，即使已打开邮箱显示也仅推送脱敏名称");
  const style = page.getByRole("combobox", { name: "悬浮窗样式" });
  const opacity = page.getByRole("slider", { name: "透明度" });
  check(await style.inputValue() === "ball" && await opacity.inputValue() === "90", "默认使用 90% 的迷你悬浮球");
  await style.selectOption("bar");
  await opacity.press("ArrowRight");
  await page.getByRole("checkbox", { name: "屏幕边缘吸附" }).uncheck();
  await page.getByRole("button", { name: "重置悬浮窗位置" }).click();
  await page.getByText("已重置悬浮窗位置。").waitFor();
  check(await page.evaluate(() => {
    const { hudSettings: p, hudReset } = window.__hubTest.state;
    return p.opacity === 91 && !p.snap && p.style === "bar" && p.alwaysOnTop && p.rememberPosition && hudReset;
  }), "设置项分别保存，重置位置不更改外观偏好");
  await capture("hud-settings");
  await page.evaluate(() => { window.__hubTest.state.denySave = true; });
  await style.selectOption("ball");
  await page.locator(".hud-settings [role=alert]").waitFor();
  check(await style.inputValue() === "bar", "设置保存失败时回滚并提示");
  await closePanel();
  await page.evaluate(() => {
    const { state, emit, b } = window.__hubTest;
    state.active = b;
    emit("hud-refresh-requested");
    emit("hud-refresh-requested");
  });
  await page.waitForFunction(() => {
    const { published } = window.__hubTest.state;
    return published.status === "ready" && published.label === "测试账号 B";
  });
  check(await page.evaluate(() => {
    const { published, currentQueries, savedQueries } = window.__hubTest.state;
    return published.windows[0].remainingPercent === 40 && currentQueries === 2 && savedQueries === 1;
  }), "连续刷新时重新核对当前登录，只查询一次新账号");
  await page.evaluate(() => {
    const { state, emit } = window.__hubTest;
    state.active = null;
    emit("hud-refresh-requested");
  });
  await page.waitForFunction(() => window.__hubTest.state.published.status === "signedOut");
  check(await page.evaluate(() => !window.__hubTest.state.published.windows.length), "退出登录后不显示旧账号额度");

  // The floating webview is a second Vite entry. Resize it like the native window.
  const ballSize = { width: 64, height: 64 };
  await page.setViewportSize(ballSize);
  await page.goto(base + "/hud.html");
  const ball = page.locator(".hud-ball");
  await ball.getByText("42%").waitFor();
  check(await ball.getByText("1周").isVisible(), "迷你球显示当前剩余比例更低的周期");
  await capture("hud-ball");
  await ball.dblclick();
  await page.waitForTimeout(350);
  check(await page.evaluate(() => {
    const { hudCommands } = window.__hubTest.state;
    return hudCommands.length === 1 && hudCommands[0][0] === "hud_open_main";
  }), "双击直接返回看板，不误触展开");
  await ball.click();
  await page.locator(".hud-detail").waitFor();
  await page.setViewportSize({ width: 264, height: 212 });
  const fits = () => page.locator(".hud-shell").evaluate(el =>
    el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight &&
    el.offsetWidth <= innerWidth && el.offsetHeight <= innerHeight);
  check(await fits() && await page.locator(".hud-quota").count() === 2 &&
    (await page.locator(".hud-detail").innerText()).includes("后重置"), "详情展示两个窗口与重置时间，内容未溢出");
  await capture("hud-detail");
  await page.getByRole("button", { name: "刷新当前账号" }).click();
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await ball.waitFor();
  await page.setViewportSize(ballSize);
  await ball.click({ button: "right" });
  await page.mouse.move(30, 30);
  await page.mouse.down();
  await page.mouse.move(45, 45, { steps: 4 });
  await page.mouse.up();
  await page.waitForTimeout(350);
  check(await page.evaluate(() => {
    const { hudCommands } = window.__hubTest.state;
    return hudCommands.slice(1).map(([name]) => name).join(",") ===
      "hud_expand,hud_refresh,hud_expand,hud_menu,hud_drag" &&
      hudCommands[1][1].expanded && !hudCommands[3][1].expanded;
  }), "刷新委托主窗口，失焦收起，右键菜单和拖动不误触单击");
  await page.setViewportSize({ width: 248, height: 48 });
  await page.evaluate(() => {
    const { emit, state } = window.__hubTest;
    emit("hud-settings-changed", { ...state.hudSettings, style: "bar" });
    emit("hud-summary", {
      theme: "dark", label: "特别长的账号名称测试", status: "ready", capturedAt: null, canRefresh: true,
      windows: [
        { remainingPercent: 8, resetsAt: null, windowDurationMins: 300 },
        { remainingPercent: 30, resetsAt: null, windowDurationMins: 10080 },
      ],
    });
  });
  await page.locator(".hud-bar").waitFor();
  check(await fits() && await page.locator('.hud[data-theme="dark"] [data-tone="critical"]').count() === 1 &&
    await page.locator('.hud [data-tone="low"]').count() === 1, "横条跟随深色主题，低额度分级显示，长名称不撑宽窗口");
  await capture("hud-bar");
  check(await page.evaluate(() => {
    const s = window.__hubTest.state;
    return !s.listCalls && !s.currentQueries && !s.savedQueries && !s.updateChecks && !s.notifications.length;
  }), "独立悬浮窗不运行看板刷新、版本检查或通知逻辑");

  // The native window can offer the guide before hud_init resolves or when a
  // previously hidden view is shown. Exercise both event timings.
  const guide = page.locator(".hud-guide");
  const guideFits = (above) => guide.evaluate(async (el, above) => {
    await Promise.all(document.getAnimations().filter(a => a.effect.getTiming().iterations !== Infinity)
      .map(a => a.finished));
    const card = el.getBoundingClientRect();
    const icon = document.querySelector(".hud-ball, .hud-bar").getBoundingClientRect();
    return card.left >= 0 && card.top >= 0 && card.bottom <= innerHeight && card.right <= innerWidth &&
      el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight &&
      (above ? card.bottom <= icon.top && icon.left > innerWidth / 2 : icon.bottom <= card.top);
  }, above);
  const onlyDismissed = () => page.evaluate(() => {
    const { hudCommands, hudSettings } = window.__hubTest.state;
    return hudSettings.enabled && hudCommands.length === 1 && hudCommands[0][0] === "hud_expand" &&
      hudCommands[0][1].expanded === false;
  });
  const guideUrl = base + "/hud.html?scenario=hud-guide";
  const guideSize = { width: 264, height: 276 };
  await page.setViewportSize(guideSize);
  await page.goto(guideUrl);
  await ball.getByText("42%").waitFor();
  const instructions = await guide.innerText();
  check(["单击", "双击", "拖动", "设置", "悬浮窗"].every(word => instructions.includes(word)) &&
    await guideFits(true), "首次引导在悬浮球上方完整显示操作说明和关闭路径");
  await capture("hud-guide");
  await guide.getByRole("button", { name: "知道了" }).click();
  await guide.waitFor({ state: "hidden" });
  await page.setViewportSize({ width: 248, height: 48 });
  await page.evaluate(() => {
    const { emit, state } = window.__hubTest;
    emit("hud-settings-changed", { ...state.hudSettings, style: "bar" });
  });
  await page.locator(".hud-bar").waitFor();
  check(await onlyDismissed() && !await guide.count(), "知道了只收起引导，切换样式不重复提示");

  await page.setViewportSize({ width: 264, height: 260 });
  await page.goto(base + "/hud.html");
  await ball.waitFor();
  check(!await guide.count(), "没有首次显示事件时，重新加载悬浮窗不会自行弹出引导");
  await page.evaluate(() => {
    const { emit, state } = window.__hubTest;
    emit("hud-settings-changed", { ...state.hudSettings, style: "bar" });
    emit("hud-guide", { above: false, right: false });
  });
  await page.locator(".hud-bar").waitFor();
  check(await guideFits(false), "横向悬浮条下方的引导未被窗口裁切");
  await guide.getByRole("button", { name: "关闭引导" }).click();
  await guide.waitFor({ state: "hidden" });
  check(await onlyDismissed(), "引导右上角关闭只收起提示，保留悬浮窗");

  await page.setViewportSize(guideSize);
  await page.goto(guideUrl);
  await guide.waitFor();
  await page.keyboard.press("Escape");
  await guide.waitFor({ state: "hidden" });
  check(await onlyDismissed(), "Esc 收起引导且不关闭悬浮窗功能");

  await page.goto(guideUrl);
  const disable = guide.getByRole("button", { name: "关闭悬浮窗", exact: true });
  await page.evaluate(() => { window.__hubTest.state.denySave = true; });
  await disable.click();
  await guide.getByRole("alert").waitFor();
  check(await disable.isEnabled() && await guideFits(true) &&
    await page.evaluate(() => window.__hubTest.state.hudSettings.enabled),
    "永久关闭保存失败时保留引导，显示错误且允许重试");
  await page.evaluate(() => { window.__hubTest.state.denySave = false; });
  await disable.click();
  await guide.waitFor({ state: "hidden" });
  check(await page.evaluate(() => {
    const { hudCommands, hudSettings } = window.__hubTest.state;
    return !hudSettings.enabled && hudCommands.map(([command]) => command).join(",") === "hud_disable,hud_disable";
  }), "重试成功后引导和悬浮窗一并关闭，未触发主窗口或详情");
  await page.setViewportSize({ width: 1120, height: 760 });
  await page.goto(base + "/?scenario=aliases");
  await settled();
  await settings();
  await page.locator(".hud-settings summary").click();
  check(!await enable.isChecked() && await page.evaluate(() => !window.__hubTest.state.published),
    "通过引导关闭后重启管理器，设置仍为关闭且停止发送账号摘要");
}
