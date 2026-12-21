mod account_ops;
mod app_server;
#[cfg(windows)]
mod auth_file;
mod child_process;
mod codex_desktop;
mod compatibility;
mod diagnostics;
mod hud;
mod identity;
mod json_import;
mod login;
mod login_browser;
mod quota;
mod recovery;
mod runtime;
mod subscription;
mod updates;
mod usage_cache;
mod vault;

use app_server::UsageSnapshot;
use runtime::RuntimeInfo;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager};
use usage_cache::UsageCache;
use vault::SavedAccount;

const MAX_CONCURRENT_USAGE_QUERIES: usize = 3;

struct RecoveryState(Mutex<recovery::Report>);

#[tauri::command]
fn recovery_status(state: tauri::State<'_, RecoveryState>) -> Result<recovery::Report, String> {
    state
        .0
        .lock()
        .map(|report| report.clone())
        .map_err(|_| "恢复状态不可用".into())
}

#[tauri::command]
async fn retry_recovery(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    state: tauri::State<'_, RecoveryState>,
) -> Result<recovery::Report, String> {
    let _guard = operation_state.gate.write().await;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let home = runtime::codex_home();
    let report = tokio::task::spawn_blocking(move || recovery::run(&data_dir, home))
        .await
        .map_err(|_| "恢复任务异常，请重试恢复".to_string())?;
    *state.0.lock().map_err(|_| "恢复状态不可用")? = report.clone();
    Ok(report)
}

#[tauri::command]
fn cancel_login(
    state: tauri::State<'_, Arc<login::LoginState>>,
    request_id: String,
) -> Result<bool, String> {
    state.cancel(&request_id)
}

fn login_phase(
    app: &tauri::AppHandle,
    session: &login::Session,
    phase: &'static str,
) -> Result<(), String> {
    let progress = session.phase(phase)?;
    app.emit_to("main", "login-progress", progress)
        .map_err(|_| "无法更新登录界面，请重试".into())
}

struct OperationState {
    gate: tokio::sync::RwLock<()>,
    query_slots: tokio::sync::Semaphore,
    queries: Mutex<std::collections::HashSet<String>>,
    desktop: Arc<codex_desktop::ExitController>,
}

struct QueryGuard<'a>(&'a OperationState, String);

impl OperationState {
    async fn close_desktop(
        &self,
        action: codex_desktop::Action,
        force: bool,
    ) -> Result<codex_desktop::Closed, SwitchError> {
        let desktop = self.desktop.clone();
        tokio::task::spawn_blocking(move || desktop.close(action, force))
            .await
            .map_err(|_| {
                SwitchError::desktop("无法确认 Codex 桌面端退出，请手动退出后重试".into())
            })?
            .map_err(SwitchError::from)
    }

    fn claim(&self, id: String) -> Result<QueryGuard<'_>, String> {
        if !self
            .queries
            .lock()
            .map_err(|_| "额度查询状态不可用")?
            .insert(id.clone())
        {
            return Err("该账号已有查询正在进行，请稍后刷新".into());
        }
        Ok(QueryGuard(self, id))
    }
}

impl Drop for QueryGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut queries) = self.0.queries.lock() {
            queries.remove(&self.1);
        }
    }
}

struct TrayState {
    current_account: tauri::menu::MenuItem<tauri::Wry>,
    hud: tauri::menu::MenuItem<tauri::Wry>,
    tray: tauri::tray::TrayIcon<tauri::Wry>,
    exiting: AtomicBool,
}

impl Default for OperationState {
    fn default() -> Self {
        Self {
            gate: tokio::sync::RwLock::new(()),
            query_slots: tokio::sync::Semaphore::new(MAX_CONCURRENT_USAGE_QUERIES),
            queries: Mutex::default(),
            desktop: Arc::default(),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SwitchOutcome {
    account: SavedAccount,
    cleanup_pending: bool,
    restart_requested: bool,
    restart_succeeded: bool,
    codex_was_running: bool,
    processes_closed: usize,
    restart_warning: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginOutcome {
    account: SavedAccount,
    current_auth_updated: bool,
    cleanup_pending: bool,
}

fn finish_login(
    operation: Result<LoginOutcome, String>,
    cleanup: Result<(), String>,
) -> Result<LoginOutcome, String> {
    match operation {
        Ok(mut saved) => {
            saved.cleanup_pending |= cleanup.is_err();
            Ok(saved)
        }
        Err(error) if cleanup.is_err() => Err(format!("{error}；临时文件未清理，请先检查并恢复")),
        Err(error) => Err(error),
    }
}

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum SwitchCode {
    DesktopBusy,
    DesktopUnavailable,
    DesktopExitTimeout,
    DesktopExit,
    RecoveryRequired,
    SwitchFailed,
}

#[derive(Debug, serde::Serialize)]
struct SwitchError {
    code: SwitchCode,
    message: String,
}

impl SwitchError {
    fn desktop(message: String) -> Self {
        Self {
            code: SwitchCode::DesktopExit,
            message,
        }
    }

    fn account(message: String, data_dir: &std::path::Path, isolated: &std::path::Path) -> Self {
        if recovery::has_journal(data_dir) == Ok(true) || recovery::has_isolated_leftovers(isolated)
        {
            Self {
                code: SwitchCode::RecoveryRequired,
                message,
            }
        } else {
            message.into()
        }
    }
}

impl From<codex_desktop::ExitError> for SwitchError {
    fn from(error: codex_desktop::ExitError) -> Self {
        match error {
            codex_desktop::ExitError::Busy => Self {
                code: SwitchCode::DesktopBusy,
                message: "Codex 仍有活动任务。请等任务完成或在 Codex 中停止任务，再重试正常退出。"
                    .into(),
            },
            codex_desktop::ExitError::Unavailable(message) => Self {
                code: SwitchCode::DesktopUnavailable,
                message,
            },
            codex_desktop::ExitError::TimedOut => Self {
                code: SwitchCode::DesktopExitTimeout,
                message: "Codex 桌面端尚未退出，可能仍在后台运行。".into(),
            },
            codex_desktop::ExitError::Failed(message) => Self::desktop(message),
        }
    }
}

impl From<String> for SwitchError {
    fn from(message: String) -> Self {
        Self {
            code: SwitchCode::SwitchFailed,
            message,
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RestartResult {
    succeeded: bool,
    warning: Option<String>,
    code: Option<SwitchCode>,
}

#[tauri::command]
async fn restart_codex(
    force: bool,
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
) -> Result<RestartResult, String> {
    let _guard = operation_state.gate.write().await;
    recovery::ensure_no_pending(&app.path().app_data_dir().map_err(|e| e.to_string())?)?;
    compatibility::writable(&runtime::codex_home()?)?;
    let closed = match operation_state
        .close_desktop(codex_desktop::Action::Restart, force)
        .await
    {
        Ok(closed) => closed,
        Err(error) => {
            return Ok(RestartResult {
                succeeded: false,
                warning: Some(error.message),
                code: Some(error.code),
            });
        }
    };
    let result = tokio::task::spawn_blocking(move || codex_desktop::launch(closed))
        .await
        .map_err(|_| "Codex 重启任务异常，请重试启动".to_string())?;
    Ok(RestartResult {
        succeeded: result.is_ok(),
        warning: result.err(),
        code: None,
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountList {
    accounts: Vec<SavedAccount>,
    current_account_id: Option<String>,
    access: compatibility::Access,
    paused_ids: Vec<String>,
    sync_needed: bool,
    revision: u64,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageQueryError {
    code: &'static str,
    message: String,
    reauth_required: bool,
    needs_recovery: bool,
}

impl From<String> for UsageQueryError {
    fn from(message: String) -> Self {
        let normalized = message.to_lowercase();
        let (code, reauth_required) = if normalized.contains("只读模式")
            || normalized.contains("不兼容")
            || normalized.contains("未返回可识别")
        {
            ("incompatible", false)
        } else if normalized.contains("查询期间账号已变化") {
            ("account_changed", false)
        } else if [
            "认证文件",
            "认证目录",
            "隔离认证",
            "dpapi",
            "加密账号",
            "凭据与目标",
            "账号索引",
            "auth.json 不是有效 json",
            "无法从认证文件识别账号",
        ]
        .iter()
        .any(|keyword| normalized.contains(keyword))
        {
            ("local_io", false)
        } else if [
            "not logged in",
            "invalid_grant",
            "token_revoked",
            "refresh_token_reused",
            "refresh_token_expired",
            "refresh_token_invalidated",
            "不包含 chatgpt access token",
            "登录失效",
            "未登录",
        ]
        .iter()
        .any(|keyword| normalized.contains(keyword))
        {
            ("authentication_required", true)
        } else if normalized.contains("授权待核验") {
            ("authentication_unverified", false)
        } else if normalized.contains("过于频繁") {
            ("rate_limited", false)
        } else if normalized.contains("服务暂时不可用") {
            ("service", false)
        } else if normalized.contains("超时") || normalized.contains("timeout") {
            ("timeout", false)
        } else if normalized.contains("未找到 codex") || normalized.contains("无法确定 codex home")
        {
            ("runtime_unavailable", false)
        } else if ["network", "connection", "connect", "dns", "网络", "连接"]
            .iter()
            .any(|keyword| normalized.contains(keyword))
        {
            ("network", false)
        } else if normalized.contains("app server") {
            ("app_server", false)
        } else if ["文件", "目录", "dpapi", "加密账号", "清理隔离"]
            .iter()
            .any(|keyword| normalized.contains(keyword))
        {
            ("local_io", false)
        } else {
            ("unknown", false)
        };
        Self {
            code,
            message,
            reauth_required,
            needs_recovery: false,
        }
    }
}

#[tauri::command]
async fn discover_runtime() -> Result<RuntimeInfo, String> {
    tokio::task::spawn_blocking(runtime::discover_runtime)
        .await
        .map_err(|_| "Codex 运行时检测失败")?
}

#[tauri::command]
fn update_tray_current_account(
    app: tauri::AppHandle,
    label: Option<String>,
    quota: Option<String>,
) -> Result<(), String> {
    let label = label
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "未识别当前账号".to_string());
    let clip = |s: &str, n: usize| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(n)
            .collect::<String>()
    };
    let label = clip(&label, 256);
    let label = match quota {
        Some(summary) if !summary.is_empty() => format!("{label} · {}", clip(&summary, 70)),
        _ => label,
    };
    let menu_label = label.replace('&', "&&");
    let tray_state = app.state::<TrayState>();
    tray_state
        .current_account
        .set_text(format!("当前账号：{menu_label}"))
        .map_err(|error| error.to_string())?;
    tray_state
        .tray
        .set_tooltip(Some(format!("Codex Account Hub · {}", clip(&label, 100))))
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn open_release_page() -> Result<(), String> {
    // Never use a URL from IPC or a network response as a launch target.
    let explorer =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("无法定位系统目录")?)
            .join("explorer.exe");
    std::process::Command::new(explorer)
        .arg("https://github.com/lm10rm/codex-account-hub/releases/latest")
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开项目发布页".to_string())
}

#[tauri::command]
fn notify_quota(app: tauri::AppHandle, kind: Alert) -> Result<(), String> {
    let message = match kind {
        Alert::Low => "当前账号有额度窗口剩余不超过 10%，请查看看板。",
        Alert::Blocked => "服务端报告当前账号的常规额度暂不可用。",
        Alert::Recovered => "服务端已确认当前账号的常规额度恢复可用。",
    };
    #[cfg(windows)]
    tauri_winrt_notification::Toast::new(&app.config().identifier)
        .title("Codex Account Hub")
        .text1(message)
        .show()
        .map_err(|_| "无法发送系统通知，请检查 Windows 通知设置".to_string())?;
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Alert {
    Low,
    Blocked,
    Recovered,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Diagnostics {
    version: &'static str,
    cli: Option<String>,
    source: Option<&'static str>,
    login: bool,
    handshake: bool,
    desktop: bool,
    mode: &'static str,
    reason: Option<String>,
    pending: usize,
    error: Option<String>,
    concurrency: usize,
}

#[tauri::command]
async fn diagnose_environment(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
) -> Result<Diagnostics, String> {
    let _slot = operation_state
        .query_slots
        .acquire()
        .await
        .map_err(|_| "检查队列不可用")?;
    let _guard = operation_state.gate.read().await;
    let access = compatibility::inspect(&runtime::codex_home()?);
    let data_dir = app.path().app_data_dir().map_err(|_| "应用目录不可用")?;
    let pending = vault::list_accounts(&data_dir)?
        .iter()
        .filter(|r| r.identity_pending)
        .count();
    let mut report = Diagnostics {
        version: env!("CARGO_PKG_VERSION"),
        cli: None,
        source: None,
        login: false,
        handshake: false,
        desktop: runtime::desktop_available(),
        mode: access.mode,
        reason: access.reason,
        pending,
        error: None,
        concurrency: MAX_CONCURRENT_USAGE_QUERIES,
    };
    match tokio::task::spawn_blocking(runtime::redetect)
        .await
        .map_err(|_| "运行环境检测中断")?
    {
        Ok(runtime) => {
            report.cli = Some(runtime.codex_version);
            report.source = Some(runtime.source);
            report.login = runtime.can_login;
            match app_server::diagnose(&runtime.codex_path).await {
                Ok(()) => report.handshake = true,
                Err(_) => report.error = Some("隔离握手失败，请检查 CLI 版本和临时目录权限".into()),
            }
        }
        Err(e) => report.error = Some(e),
    }
    Ok(report)
}

#[tauri::command]
async fn query_current_usage(
    background: Option<bool>,
    expected_id: Option<String>,
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    usage_cache: tauri::State<'_, UsageCache>,
) -> Result<UsageSnapshot, UsageQueryError> {
    let _query_slot = operation_state
        .query_slots
        .acquire()
        .await
        .map_err(|_| "额度查询队列已关闭".to_string())?;
    let _guard = operation_state.gate.read().await;
    let runtime = discover_runtime().await?;
    compatibility::writable(&runtime.codex_home)?;
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    recovery::ensure_no_pending(&data_dir)?;
    let before =
        vault::read_optional_auth(&runtime.codex_home)?.ok_or_else(|| "当前未登录".to_string())?;
    let current = vault::auth_identity(&before)?;
    if expected_id.as_ref().is_some_and(|id| id != &current) {
        return Err("查询期间账号已变化，请重新刷新".to_string().into());
    }
    let _query = operation_state.claim(current.clone())?;
    let history = app.state::<diagnostics::History>();
    if background.unwrap_or(false) && history.denied(&current, &before) {
        return Err("登录失效，已暂停自动刷新，请重新授权".to_string().into());
    }
    let result = app_server::query_usage_owned(
        &runtime.codex_path,
        &runtime.codex_home,
        false,
        background.unwrap_or(false),
    )
    .await
    .map_err(UsageQueryError::from);
    let after = vault::read_optional_auth(&runtime.codex_home)?
        .ok_or_else(|| "查询期间账号已变化，请重新刷新".to_string())?;
    if result.as_ref().is_ok_and(|s| s.account_id != current)
        || identity::parse(&after)? != identity::parse(&before)?
    {
        return Err("查询期间账号已变化，请重新刷新".to_string().into());
    }
    history.query(
        &current,
        "当前账号",
        Some(if result.is_err() { &before } else { &after }),
        result.as_ref().err(),
    );
    let snapshot = result?;
    if vault::sync_rotation(&data_dir, &runtime.codex_home, &before, &after) == Ok(true) {
        history.event(Some(&current), "同步授权", "同一登录已自动更新");
    }
    Ok(usage_cache.store(&data_dir, current, snapshot).await?)
}

#[tauri::command]
async fn load_usage_cache(
    usage_cache: tauri::State<'_, UsageCache>,
) -> Result<std::collections::HashMap<String, UsageSnapshot>, String> {
    Ok(usage_cache.all().await)
}

#[tauri::command]
async fn list_saved_accounts(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
) -> Result<AccountList, String> {
    let _guard = operation_state.gate.read().await;
    let codex_home = runtime::codex_home()?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let access = compatibility::inspect(&codex_home);
    let active_id = access.current.clone();
    let mut accounts = vault::list_accounts(&data_dir)?;
    let history = app.state::<diagnostics::History>();
    let current = vault::read_optional_auth(&codex_home).ok().flatten();
    if let Some(id) = active_id.as_deref()
        && current
            .as_deref()
            .and_then(|bytes| vault::auth_identity(bytes).ok())
            .as_deref()
            != Some(id)
    {
        return Err("读取期间登录已变化，请刷新后重试".into());
    }
    let revision = history.observe(current.as_deref());
    let mut paused_ids = Vec::new();
    let mut sync_needed = false;
    for account in &mut accounts {
        account.is_active = active_id.as_deref() == Some(account.id.as_str());
        if !account.identity_pending {
            account.vault_issue = vault::check_storage(&data_dir, account).err();
        }
        if account.is_active {
            if let Some(auth) = current.as_deref() {
                sync_needed = vault::needs_sync(&data_dir, &account.id, auth);
                if history.denied(&account.id, auth) {
                    paused_ids.push(account.id.clone());
                }
            }
        } else if history.has_marker(&account.id)
            && let Ok(auth) = vault::load_saved_auth(&data_dir, &account.id)
            && history.denied(&account.id, &auth)
        {
            paused_ids.push(account.id.clone());
        }
    }
    Ok(AccountList {
        paused_ids,
        revision,
        sync_needed,
        accounts,
        current_account_id: active_id,
        access,
    })
}

#[tauri::command]
async fn import_current_account(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    label: Option<String>,
    expected_id: Option<String>,
    expected_revision: Option<u64>,
) -> Result<SavedAccount, String> {
    let _guard = operation_state.gate.write().await;
    let runtime = discover_runtime().await?;
    compatibility::writable(&runtime.codex_home)?;
    let history = app.state::<diagnostics::History>();
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    recovery::ensure_no_pending(&data_dir)?;
    let before = vault::read_optional_auth(&runtime.codex_home)?.ok_or("当前未登录")?;
    let id = vault::auth_identity(&before)?;
    if expected_id.as_ref() != Some(&id)
        || expected_revision != Some(history.observe(Some(&before)))
    {
        return Err("当前登录已变化，请刷新后重新确认".into());
    }
    let verified =
        app_server::query_usage_owned(&runtime.codex_path, &runtime.codex_home, false, false).await;
    if let Err(err) = &verified {
        history.query(
            &id,
            "导入校验",
            Some(&before),
            Some(&UsageQueryError::from(err.clone())),
        );
    }
    let verified = verified?;
    let _commit = compatibility::commit_lock(&runtime.codex_home)?;
    compatibility::writable(&runtime.codex_home)?;
    let after = vault::read_optional_auth(&runtime.codex_home)?.ok_or("当前登录已变化")?;
    if id != verified.account_id
        || identity::parse(&before)? != identity::parse(&after)?
        || (before != after && identity::parse(&before)?.session.is_none())
    {
        return Err("当前登录已变化，请重新导入".into());
    }
    let account = verified.account;
    recovery::ensure_no_pending(&data_dir)?;
    let saved = vault::import_current(&data_dir, &runtime.codex_home, account, label)?;
    history.query(&id, "导入校验", Some(&after), None);
    history.event(Some(&id), "导入当前登录", "已保存授权");
    Ok(saved)
}

#[tauri::command]
async fn query_saved_usage(
    background: Option<bool>,
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    usage_cache: tauri::State<'_, UsageCache>,
    account_id: String,
) -> Result<UsageSnapshot, UsageQueryError> {
    let _query_slot = operation_state
        .query_slots
        .acquire()
        .await
        .map_err(|_| "额度查询队列已关闭".to_string())?;
    let _guard = operation_state.gate.read().await;
    let runtime = discover_runtime().await?;
    compatibility::writable(&runtime.codex_home)?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if compatibility::inspect(&runtime.codex_home)
        .current
        .as_deref()
        == Some(&account_id)
    {
        return Err("查询期间账号已变化，请重新刷新".to_string().into());
    }
    let _query = operation_state.claim(account_id.clone())?;
    let history = app.state::<diagnostics::History>();
    let snapshot = query_isolated(
        &history,
        &runtime,
        &data_dir,
        &account_id,
        background.unwrap_or(false),
    )
    .await?;
    if snapshot.account_id != account_id
        || compatibility::inspect(&runtime.codex_home).current.as_ref() == Some(&account_id)
    {
        return Err("查询期间账号已变化，请重新刷新".to_string().into());
    }
    Ok(usage_cache.store(&data_dir, account_id, snapshot).await?)
}

#[tauri::command]
async fn add_account_with_login(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    label: Option<String>,
    auto_close: Option<bool>,
    login_state: tauri::State<'_, Arc<login::LoginState>>,
    request_id: String,
) -> Result<LoginOutcome, String> {
    let session = login_state.begin(request_id.clone())?;
    login_phase(&app, &session, "queued")?;
    let _guard = session.wait(operation_state.gate.write()).await?;
    let runtime = discover_runtime().await?;
    compatibility::writable(&runtime.codex_home)?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if !runtime.can_login {
        return Err("当前 Codex 不支持所需的登录流程".into());
    }
    recovery::ensure_no_pending(&data_dir)?;
    let login_home = create_login_home(&data_dir)?;

    let operation = async {
        login_phase(&app, &session, "waiting")?;
        login::run(&runtime.codex_path, &login_home, &session, &app).await?;
        let home_text = login_home
            .to_str()
            .ok_or_else(|| "隔离登录目录不是有效路径".to_string())?;
        login_phase(&app, &session, "verifying")?;
        let account = session
            .wait(app_server::verify_account(
                &runtime.codex_path,
                home_text,
                true,
            ))
            .await??;
        recovery::ensure_idle(&login_home)?;
        login_phase(&app, &session, "saving")?;
        let _commit = compatibility::commit_lock(&runtime.codex_home)?;
        let id = vault::isolated_account_id(&login_home)?;
        if id != account.account_id {
            return Err("验证期间登录发生变化".into());
        }
        vault::ensure_new_login(&data_dir, &runtime.codex_home, &id)?;
        Ok(LoginOutcome {
            account: vault::import_current(&data_dir, home_text, account.account, label)?,
            current_auth_updated: false,
            cleanup_pending: false,
        })
    }
    .await;
    account_ops::finish(
        &app,
        &request_id,
        auto_close.unwrap_or(true) || operation.is_err(),
    );
    let cleanup = recovery::cleanup_login(&login_home).await;

    let history = app.state::<diagnostics::History>();
    let result = finish_login(operation, cleanup);
    match &result {
        Ok(saved) => history.event(
            Some(&saved.account.id),
            "添加账号",
            if saved.cleanup_pending {
                "已保存独立登录，清理待处理"
            } else {
                "已保存独立登录"
            },
        ),
        Err(_) => history.event(None, "添加账号", "已取消或未完成"),
    }
    result
}

#[tauri::command]
async fn reauthorize_account(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    account_id: String,
    auto_close: Option<bool>,
    login_state: tauri::State<'_, Arc<login::LoginState>>,
    request_id: String,
) -> Result<LoginOutcome, String> {
    let session = login_state.begin(request_id.clone())?;
    login_phase(&app, &session, "queued")?;
    let _guard = session.wait(operation_state.gate.write()).await?;
    let runtime = discover_runtime().await?;
    compatibility::writable(&runtime.codex_home)?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    vault::find_account(&data_dir, &account_id)?;
    let expected = vault::read_optional_auth(&runtime.codex_home)?;
    if !runtime.can_login {
        return Err("当前 Codex 不支持所需的登录流程".into());
    }
    recovery::ensure_no_pending(&data_dir)?;
    let login_home = create_login_home(&data_dir)?;

    let operation = async {
        login_phase(&app, &session, "waiting")?;
        login::run(&runtime.codex_path, &login_home, &session, &app).await?;
        let logged_in_id = vault::isolated_account_id(&login_home)?;
        if logged_in_id != account_id {
            return Err("登录的不是所选账号，已取消覆盖；请用该账号重新登录".to_string());
        }
        let home_text = login_home
            .to_str()
            .ok_or_else(|| "隔离登录目录不是有效路径".to_string())?;
        login_phase(&app, &session, "verifying")?;
        let account = session
            .wait(app_server::verify_account(
                &runtime.codex_path,
                home_text,
                true,
            ))
            .await??;
        recovery::ensure_idle(&login_home)?;
        login_phase(&app, &session, "saving")?;
        vault::complete_reauthorization(
            &data_dir,
            &runtime.codex_home,
            &login_home,
            &account_id,
            account.account,
            expected.as_deref(),
        )
    }
    .await;
    account_ops::finish(
        &app,
        &request_id,
        auto_close.unwrap_or(true) || operation.is_err(),
    );
    let cleanup = recovery::cleanup_login(&login_home).await;
    let result = finish_login(operation, cleanup);
    app.state::<diagnostics::History>().event(
        Some(&account_id),
        "重新授权",
        match &result {
            Ok(saved) if saved.cleanup_pending => "已保存新授权，清理待处理",
            Ok(_) => "已保存新授权",
            Err(_) => "已取消或未完成",
        },
    );
    result
}

#[tauri::command]
async fn rename_saved_account(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    account_id: String,
    label: String,
) -> Result<SavedAccount, String> {
    let _guard = operation_state.gate.write().await;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    compatibility::writable(&runtime::codex_home()?)?;
    recovery::ensure_no_pending(&data_dir)?;
    vault::rename_account(&data_dir, &account_id, &label)
}

#[tauri::command]
async fn delete_saved_account(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    usage_cache: tauri::State<'_, UsageCache>,
    account_id: String,
) -> Result<Option<String>, String> {
    let _guard = operation_state.gate.write().await;
    let runtime = discover_runtime().await?;
    compatibility::writable(&runtime.codex_home)?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let _commit = compatibility::commit_lock(&runtime.codex_home)?;
    recovery::ensure_no_pending(&data_dir)?;
    let current_id = vault::read_optional_auth(&runtime.codex_home)?
        .as_deref()
        .map(vault::auth_identity)
        .transpose()?;
    let staged = vault::delete_account(&data_dir, &account_id, current_id.as_deref())?;
    app.state::<diagnostics::History>().forget(&account_id);
    let subscription = app
        .state::<subscription::Subscriptions>()
        .remove(&data_dir, &account_id);
    let usage = usage_cache.remove(&data_dir, &account_id).await;
    let mut warnings = Vec::new();
    if staged {
        warnings.push("删除暂存文件仍在保险库中，已保留供核对");
    }
    if subscription.is_err() || usage.is_err() {
        warnings.push("本机缓存未完全清理");
    }
    Ok((!warnings.is_empty()).then(|| warnings.join("。")))
}

#[tauri::command]
async fn switch_saved_account(
    app: tauri::AppHandle,
    operation_state: tauri::State<'_, OperationState>,
    account_id: String,
    restart_codex: bool,
    force: bool,
    offline: bool,
) -> Result<SwitchOutcome, SwitchError> {
    let _guard = operation_state.gate.write().await;
    let runtime = discover_runtime().await?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    compatibility::writable(&runtime.codex_home)?;
    if recovery::has_journal(&data_dir)? {
        return Err(SwitchError {
            code: SwitchCode::RecoveryRequired,
            message: "上次认证更新尚未完成，请先检查并恢复。".into(),
        });
    }
    let expected = vault::read_optional_auth(&runtime.codex_home)?;
    let account = vault::find_account(&data_dir, &account_id)?;
    let isolated = account.runtime_home(&data_dir);
    if expected
        .as_deref()
        .and_then(|b| vault::auth_identity(b).ok())
        .as_deref()
        == Some(&account_id)
    {
        return Err("此账号已是当前登录，请刷新列表".to_string().into());
    }
    let history = app.state::<diagnostics::History>();
    if history.has_marker(&account_id)
        && history.denied(
            &account_id,
            &vault::load_saved_auth(&data_dir, &account_id)?,
        )
    {
        return Err("目标账号授权已失效，请先手动验证或重新授权"
            .to_string()
            .into());
    }
    if let Some(auth) = expected.as_deref()
        && let Ok(id) = vault::auth_identity(auth)
        && vault::list_accounts(&data_dir)?.iter().any(|a| a.id == id)
        && vault::needs_sync(&data_dir, &id, auth)
    {
        return Err("当前登录与已保存授权不同，请先更新已保存授权"
            .to_string()
            .into());
    }
    // Verify the target in isolation *before* asking a live desktop to close.
    let verify = if offline {
        vault::verify_saved_target(&data_dir, &account_id)
    } else {
        query_isolated(&history, &runtime, &data_dir, &account_id, false)
            .await
            .map_err(|error| error.message)
            .and_then(|snapshot| {
                if snapshot.account_id == account_id {
                    Ok(())
                } else {
                    Err("目标身份不一致，切换已取消".into())
                }
            })
    };
    if let Err(error) = verify {
        return Err(SwitchError::account(error, &data_dir, &isolated));
    }
    if vault::read_optional_auth(&runtime.codex_home)? != expected {
        return Err("验证期间登录已变化，请刷新后重试".to_string().into());
    }
    let closed = if restart_codex {
        Some(
            operation_state
                .close_desktop(
                    codex_desktop::Action::Switch {
                        account_id: account_id.clone(),
                        offline,
                    },
                    force,
                )
                .await?,
        )
    } else {
        None
    };
    let home = runtime.codex_home;
    let commit_dir = data_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        if restart_codex {
            codex_desktop::ensure_stopped().map_err(SwitchError::desktop)?;
        }
        vault::checked_switch(&commit_dir, &account_id, &home, expected)
            .map_err(|error| SwitchError::account(error, &commit_dir, &isolated))
    })
    .await
    .unwrap_or_else(|_| {
        Err(SwitchError::account(
            "切换操作中断，请检查当前登录状态。".into(),
            &data_dir,
            &account.runtime_home(&data_dir),
        ))
    });
    if let Err(mut error) = result {
        if error.code != SwitchCode::DesktopExit
            && let Some(closed) = closed
            && closed.was_running()
        {
            let reopened = tokio::task::spawn_blocking(move || codex_desktop::launch(closed)).await;
            if !matches!(reopened, Ok(Ok(_))) {
                error.message.push_str("。桌面端未重新打开，请手动启动。");
            }
        }
        return Err(error);
    }
    let cleanup_pending = result?;
    history.event(
        Some(&account.id),
        "切换账号",
        if cleanup_pending {
            "已切换，恢复记录待清理"
        } else if offline {
            "本机切换，未在线验证"
        } else {
            "已验证并切换"
        },
    );
    if cleanup_pending {
        return Ok(SwitchOutcome {
            account,
            cleanup_pending,
            restart_requested: restart_codex,
            restart_succeeded: false,
            codex_was_running: closed.as_ref().is_some_and(|c| c.was_running()),
            processes_closed: closed.as_ref().map_or(0, |c| c.count()),
            restart_warning: Some("请先检查并恢复，再启动 Codex。".into()),
        });
    }
    let Some(closed) = closed else {
        return Ok(SwitchOutcome {
            account,
            cleanup_pending,
            restart_requested: false,
            restart_succeeded: false,
            codex_was_running: false,
            processes_closed: 0,
            restart_warning: None,
        });
    };
    let was_running = closed.was_running();
    let processes_closed = closed.count();
    let restart_result = tokio::task::spawn_blocking(move || codex_desktop::launch(closed))
        .await
        .unwrap_or_else(|_| Err("桌面端启动任务异常，请重试启动".into()));
    Ok(SwitchOutcome {
        account,
        cleanup_pending,
        restart_requested: true,
        restart_succeeded: restart_result.is_ok(),
        codex_was_running: was_running,
        processes_closed,
        restart_warning: restart_result.err(),
    })
}

async fn query_isolated(
    history: &diagnostics::History,
    runtime: &RuntimeInfo,
    data_dir: &std::path::Path,
    account_id: &str,
    background: bool,
) -> Result<UsageSnapshot, UsageQueryError> {
    if background
        && history.has_marker(account_id)
        && history.denied(account_id, &vault::load_saved_auth(data_dir, account_id)?)
    {
        return Err("登录失效，已暂停自动刷新，请重新授权".to_string().into());
    }
    let home = vault::prepare_isolated_home(data_dir, account_id)?;
    let path = home
        .to_str()
        .ok_or_else(|| "隔离运行目录不是有效路径".to_string())?;
    // Preparing the isolated home can recover a rotation interrupted on a previous run.
    let auth = vault::read_optional_auth(path).ok().flatten();
    let result = app_server::query_usage_owned(&runtime.codex_path, path, true, background).await;
    let cleanup = vault::finish_isolated_home(data_dir, account_id, &home)
        .and_then(|_| recovery::cleanup_codex_temps(&home).map(|_| ()));
    let outcome = finish_query(result, cleanup);
    history.query(
        account_id,
        "已保存账号",
        auth.as_deref(),
        outcome.as_ref().err(),
    );
    outcome
}

fn create_login_home(data_dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let login_home = data_dir
        .join("login")
        .join(format!("{}-{nonce}", std::process::id()));
    recovery::checked_path(&login_home)?;
    std::fs::create_dir_all(data_dir.join("login")).map_err(|_| "无法创建登录目录")?;
    std::fs::create_dir(&login_home).map_err(|_| "无法创建独立的登录目录")?;
    Ok(login_home)
}

// Isolated verification cannot authorize a switch until writeback finishes.
// Classify the RPC independently so a cleanup failure never changes a pause.
fn finish_query(
    result: Result<UsageSnapshot, String>,
    cleanup: Result<(), String>,
) -> Result<UsageSnapshot, UsageQueryError> {
    let result = result.map_err(UsageQueryError::from);
    if cleanup.is_ok() {
        return result;
    }
    let (code, message, reauth_required) = match result {
        Ok(_) => ("local_io", "额度已读取".to_string(), false),
        Err(error) => (error.code, error.message, error.reauth_required),
    };
    Err(UsageQueryError {
        code,
        message: format!("{message}；隔离授权回写或清理未完成，请检查并恢复"),
        reauth_required,
        needs_recovery: true,
    })
}

fn show_main_window(app: &tauri::AppHandle) {
    hud::hide(app);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn setup_tray(app: &mut tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let open_item = MenuItem::with_id(
        app,
        "tray-open",
        "打开 Codex Account Hub",
        true,
        None::<&str>,
    )?;
    let current_account = MenuItem::with_id(
        app,
        "tray-current-account",
        "当前账号：正在读取…",
        false,
        None::<&str>,
    )?;
    let refresh_item = MenuItem::with_id(app, "tray-refresh", "刷新全部账号", true, None::<&str>)?;
    let hud = MenuItem::with_id(
        app,
        "tray-hud",
        "显示悬浮窗",
        app.state::<hud::State>().enabled(),
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "tray-quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open_item,
            &current_account,
            &refresh_item,
            &hud,
            &separator,
            &quit_item,
        ],
    )?;

    let tray = TrayIconBuilder::with_id("main-tray")
        .icon(
            app.default_window_icon()
                .cloned()
                .ok_or_else(|| tauri::Error::AssetNotFound("default window icon".into()))?,
        )
        .tooltip("Codex Account Hub")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "tray-open" => show_main_window(app),
            "tray-refresh" => {
                let _ = app.emit_to("main", "tray-refresh-requested", ());
            }
            "tray-quit" => {
                app.state::<TrayState>()
                    .exiting
                    .store(true, Ordering::SeqCst);
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Ok(dir) = app.path().app_data_dir() {
                        let _ = app.state::<UsageCache>().flush(&dir).await;
                    }
                    app.exit(0);
                });
            }
            id => hud::on_menu(app, id),
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    app.manage(TrayState {
        current_account,
        hud,
        tray,
        exiting: AtomicBool::new(false),
    });
    Ok(())
}

fn start_background_clock(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut clock = tokio::time::interval(Duration::from_secs(30));
        clock.tick().await;
        loop {
            clock.tick().await;
            if app.emit_to("main", "background-refresh-clock", ()).is_err() {
                break;
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Updates::default())
        .manage(json_import::Imports::default())
        .manage(account_ops::Browser::default())
        .manage(OperationState::default())
        .manage(Arc::new(login::LoginState::default()))
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            app.manage(RecoveryState(Mutex::new(recovery::run(
                &data_dir,
                runtime::codex_home(),
            ))));
            app.manage(diagnostics::History::load(&data_dir));
            let _ = login_browser::cleanup(&data_dir);
            app.manage(UsageCache::load(&data_dir));
            app.manage(subscription::Subscriptions::load(&data_dir));
            app.manage(hud::State::load(&data_dir));
            setup_tray(app)?;
            start_background_clock(app.handle());
            Ok(())
        })
        .on_webview_event(|view, event| {
            if view.label() == "main"
                && let tauri::WebviewEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) =
                    event
            {
                json_import::dropped(view.app_handle(), paths);
            }
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) =
                    event
            {
                json_import::dropped(window.app_handle(), paths);
            }
            if matches!(window.label(), "main" | "hud")
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
                && !window.state::<TrayState>().exiting.load(Ordering::SeqCst)
            {
                api.prevent_close();
                if window.label() == "main" {
                    if window.hide().is_ok() {
                        hud::show(window.app_handle());
                    }
                } else {
                    hud::hide(window.app_handle());
                }
            }
        })
        .invoke_handler(route_command)
        .run(tauri::generate_context!())
        .expect("error while running Codex Account Hub");
}

// Capabilities cover plugin permissions. App commands require their own per-webview boundary.
fn route_command(invoke: tauri::ipc::Invoke) -> bool {
    let handler: fn(tauri::ipc::Invoke) -> bool = match invoke.message.webview().label() {
        "hud" => tauri::generate_handler![
            hud::hud_init,
            hud::hud_expand,
            hud::hud_drag,
            hud::hud_menu,
            hud::hud_refresh,
            hud::hud_disable,
            hud::hud_open_main
        ],
        "main" => tauri::generate_handler![
            hud::get_hud_settings,
            hud::set_hud_settings,
            hud::reset_hud_position,
            hud::publish_hud,
            discover_runtime,
            recovery_status,
            retry_recovery,
            cancel_login,
            account_ops::open_login_browser,
            account_ops::copy_login_url,
            account_ops::cleanup_login_browsers,
            account_ops::detach_account,
            diagnostics::get_diagnostics,
            diagnostics::export_diagnostics,
            restart_codex,
            update_tray_current_account,
            notify_quota,
            open_release_page,
            updates::check_update,
            updates::install_update,
            updates::cancel_update,
            diagnose_environment,
            subscription::load_subscription_cache,
            subscription::query_subscription,
            load_usage_cache,
            query_current_usage,
            list_saved_accounts,
            import_current_account,
            json_import::begin_json_import,
            json_import::close_json_import,
            json_import::preview_json_import,
            json_import::confirm_json_import,
            query_saved_usage,
            add_account_with_login,
            reauthorize_account,
            rename_saved_account,
            delete_saved_account,
            switch_saved_account
        ],
        _ => return false,
    };
    handler(invoke)
}

#[cfg(test)]
mod query_error_tests {
    use super::*;

    #[test]
    fn isolated_query_needs_successful_writeback_before_switching() {
        let snapshot = quota::to_snapshot(
            &serde_json::Value::Null,
            &serde_json::json!({"ordinaryUsageAllowed":false}),
        );
        assert!(finish_query(Ok(snapshot.clone()), Ok(())).is_ok());
        let error = finish_query(Ok(snapshot), Err("private".into())).unwrap_err();
        assert!(error.needs_recovery && !error.reauth_required);
        assert_eq!(error.code, "local_io");
        assert!(error.message.contains("额度已读取") && !error.message.contains("private"));
    }

    #[test]
    fn login_commit_and_cleanup_have_independent_results() {
        let saved = |current_auth_updated, cleanup_pending| LoginOutcome {
            account: serde_json::from_value(serde_json::json!({
                "id":"fixture", "label":"test", "importedAt":1
            }))
            .unwrap(),
            current_auth_updated,
            cleanup_pending,
        };
        for updated in [false, true] {
            for cleanup in [Ok(()), Err("private".to_string())] {
                let pending = cleanup.is_err();
                let result = finish_login(Ok(saved(updated, false)), cleanup).unwrap();
                let wire = serde_json::to_value(result).unwrap();
                assert_eq!(wire["account"]["id"], "fixture");
                assert_eq!(wire["currentAuthUpdated"], updated);
                assert_eq!(wire["cleanupPending"], pending);
                assert!(!wire.to_string().contains("private"));
            }
        }
        assert!(
            finish_login(Ok(saved(true, true)), Ok(()))
                .unwrap()
                .cleanup_pending
        );
        assert_eq!(
            finish_login(Err("登录已取消".into()), Ok(()))
                .err()
                .unwrap(),
            "登录已取消"
        );
        let error = finish_login(Err("未保存".into()), Err("private".into()))
            .err()
            .unwrap();
        assert!(
            error.contains("未保存") && error.contains("检查并恢复") && !error.contains("private")
        );
    }

    #[test]
    fn switch_errors_route_desktop_failures_separately_from_actual_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let isolated = dir.path().join("runtime").join("fixture");
        std::fs::create_dir_all(&isolated).unwrap();
        let classify = || SwitchError::account("fixture".into(), dir.path(), &isolated);
        assert_eq!(classify().code, SwitchCode::SwitchFailed);
        std::fs::write(isolated.join("auth.json.lock"), []).unwrap();
        std::fs::write(isolated.join(".auth-not-temp"), []).unwrap();
        assert_eq!(classify().code, SwitchCode::SwitchFailed);
        for file in ["hub-child.json", "auth.json", ".auth-a1B2c3"] {
            let path = isolated.join(file);
            std::fs::write(&path, []).unwrap();
            assert_eq!(
                serde_json::to_value(classify()).unwrap()["code"],
                "recovery_required"
            );
            std::fs::remove_file(path).unwrap();
        }
        std::fs::write(dir.path().join("switch-transaction.dpapi"), []).unwrap();
        assert_eq!(classify().code, SwitchCode::RecoveryRequired);
        let pid = SwitchError::from(codex_desktop::ExitError::Failed("PID 123".into()));
        assert_eq!(serde_json::to_value(pid).unwrap()["code"], "desktop_exit");
        let busy = SwitchError::from(codex_desktop::ExitError::Busy);
        assert_eq!(serde_json::to_value(busy).unwrap()["code"], "desktop_busy");
        let unknown = SwitchError::from(codex_desktop::ExitError::Unavailable("fixture".into()));
        assert_eq!(
            serde_json::to_value(unknown).unwrap()["code"],
            "desktop_unavailable"
        );
        let timeout = SwitchError::from(codex_desktop::ExitError::TimedOut);
        assert_eq!(
            serde_json::to_value(timeout).unwrap()["code"],
            "desktop_exit_timeout"
        );
    }

    #[test]
    fn simultaneous_queries_cannot_share_one_account() {
        let state = OperationState::default();
        let a = state.claim("a".into()).unwrap();
        assert!(state.claim("a".into()).is_err());
        let _b = state.claim("b".into()).unwrap();
        drop(a);
        assert!(state.claim("a".into()).is_ok());
    }

    #[test]
    fn classifies_actionable_usage_errors() {
        let auth = UsageQueryError::from("当前 auth.json 不包含 ChatGPT access token".to_string());
        assert_eq!(auth.code, "authentication_required");
        assert!(auth.reauth_required);

        for message in [
            "无法读取当前认证文件：Access is denied",
            "无法读取隔离认证状态",
            "DPAPI 解密失败",
            "当前 auth.json 不是有效 JSON",
        ] {
            let error = UsageQueryError::from(message.to_string());
            assert_eq!(error.code, "local_io");
            assert!(!error.reauth_required);
        }
        let changed =
            UsageQueryError::from("查询期间账号已变化，已丢弃本次结果，请重新刷新".to_string());
        assert_eq!(changed.code, "account_changed");
        assert!(!changed.reauth_required);
        assert!(
            UsageQueryError::from("App Server 请求失败：refresh_token_reused".to_string())
                .reauth_required
        );

        assert_eq!(
            UsageQueryError::from("App Server 请求超时".to_string()).code,
            "timeout"
        );
        assert_eq!(
            UsageQueryError::from("未找到 codex.exe".to_string()).code,
            "runtime_unavailable"
        );
    }
}
