use crate::{
    OperationState, RestartResult, SwitchError, codex_desktop, compatibility, diagnostics::History,
    login::LoginState, login_browser, recovery, runtime, vault,
};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, State};

// Serialize the availability check together with opening / finishing the window.
#[derive(Default)]
pub struct Browser(Mutex<login_browser::LoginBrowser>);

#[tauri::command(async)]
pub fn open_login_browser(
    app: AppHandle,
    request_id: String,
    browser: String,
) -> Result<(), String> {
    let windows = app.state::<Browser>();
    let window = windows.0.lock().map_err(|_| "登录窗口状态不可用")?;
    let url = app.state::<Arc<LoginState>>().auth_url(&request_id)?;
    let dir = app.path().app_data_dir().map_err(|_| "无法定位应用目录")?;
    window.open(&dir, &request_id, &url, &browser)?;
    app.state::<History>().event(
        None,
        "打开登录",
        if browser == "default" {
            "系统浏览器"
        } else {
            "独立临时窗口"
        },
    );
    Ok(())
}

#[tauri::command(async)]
pub fn copy_login_url(app: AppHandle, request_id: String) -> Result<(), String> {
    let windows = app.state::<Browser>();
    let _lock = windows.0.lock().map_err(|_| "登录窗口状态不可用")?;
    let url = app.state::<Arc<LoginState>>().auth_url(&request_id)?;
    login_browser::copy(&url)?;
    app.state::<History>()
        .event(None, "登录链接", "已复制到剪贴板");
    Ok(())
}

pub fn finish(app: &AppHandle, request_id: &str, auto_close: bool) {
    let windows = app.state::<Browser>();
    if let Ok(window) = windows.0.lock() {
        let _ = app.state::<Arc<LoginState>>().cancel(request_id);
        window.finish(request_id, auto_close);
    }
}

#[tauri::command(async)]
pub fn cleanup_login_browsers(
    app: AppHandle,
    operation_state: State<'_, OperationState>,
) -> Result<usize, String> {
    let _guard = operation_state
        .gate
        .try_write()
        .map_err(|_| "账号操作进行中，请稍后清理")?;
    let dir = app.path().app_data_dir().map_err(|_| "无法定位应用目录")?;
    login_browser::cleanup(&dir)
}

#[tauri::command]
pub async fn detach_account(
    app: AppHandle,
    operation_state: State<'_, OperationState>,
    account_id: String,
    force: bool,
) -> Result<RestartResult, SwitchError> {
    let _guard = operation_state.gate.write().await;
    let home = runtime::codex_home()?;
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    compatibility::writable(&home)?;
    recovery::ensure_no_pending(&dir)?;
    let expected = vault::detachable_auth(&dir, &home, &account_id)?;
    let history = app.state::<History>();
    if history.denied(&account_id, &expected) {
        return Err("当前授权已失效，请先重新授权".to_string().into());
    }
    let closed = operation_state
        .close_desktop(
            codex_desktop::Action::Detach {
                account_id: account_id.clone(),
            },
            force,
        )
        .await?;
    let id = account_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        codex_desktop::ensure_stopped().map_err(SwitchError::desktop)?;
        vault::detach(&dir, &home, &id, &expected).map_err(SwitchError::from)
    })
    .await
    .unwrap_or_else(|_| Err("本机退出操作中断，请检查登录状态".to_string().into()));
    if let Err(mut error) = result {
        if closed.was_running()
            && error.code != crate::SwitchCode::DesktopExit
            && !matches!(
                tokio::task::spawn_blocking(move || codex_desktop::launch(closed)).await,
                Ok(Ok(_))
            )
        {
            error.message.push_str("。桌面端未重新打开，请手动启动。");
        }
        return Err(error);
    }
    history.event(
        Some(&account_id),
        "本机退出",
        "已保留加密授权，未请求服务端注销",
    );
    let restart = tokio::task::spawn_blocking(move || codex_desktop::launch(closed))
        .await
        .unwrap_or_else(|_| Err("请手动启动 Codex".into()));
    Ok(RestartResult {
        succeeded: restart.is_ok(),
        warning: restart.err(),
        code: None,
    })
}
