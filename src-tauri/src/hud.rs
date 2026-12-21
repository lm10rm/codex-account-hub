//! A local display window. Only the main dashboard can publish a quota summary.
mod layout;

use crate::{TrayState, recovery, show_main_window, vault};
use layout::Point;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, atomic::Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Style {
    #[default]
    Ball,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Compact,
    Guide,
    Detail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Settings {
    enabled: bool,
    style: Style,
    always_on_top: bool,
    snap: bool,
    opacity: u8,
    remember_position: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            style: Style::Ball,
            always_on_top: true,
            snap: true,
            opacity: 90,
            remember_position: true,
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Preferences {
    settings: Settings,
    position: Option<Point>,
    #[serde(default, rename = "guideSeen")]
    guide_seen: bool,
}

impl Preferences {
    fn read(path: &Path) -> Option<Self> {
        recovery::checked_path(path).ok()?;
        let bytes = match std::fs::read(path) {
            // Only a missing file (new install or upgrade from pre-HUD versions)
            // enables the default without a saved choice.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Self::default()),
            result => result.ok()?,
        };
        let mut prefs = serde_json::from_slice::<Self>(&bytes).ok()?;
        if !prefs.settings.remember_position {
            prefs.position = None;
        }
        (50..=100)
            .contains(&prefs.settings.opacity)
            .then_some(prefs)
    }

    fn initial_view(&self) -> View {
        if self.guide_seen {
            View::Compact
        } else {
            View::Guide
        }
    }
}

#[derive(Default)]
struct Session {
    prefs: Preferences,
    summary: Option<Value>,
    requested: bool,
    creating: bool,
    generation: u64,
    ready: bool,
    view: View,
    anchor: Option<Point>,
}

pub(crate) struct State {
    path: PathBuf,
    session: Mutex<Session>,
}

impl State {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("hud-settings.json");
        // A corrupt or inaccessible preference must not override a possible opt-out.
        let prefs = Preferences::read(&path).unwrap_or_else(|| Preferences {
            settings: Settings {
                enabled: false,
                ..Settings::default()
            },
            ..Preferences::default()
        });
        Self {
            path,
            session: Mutex::new(Session {
                prefs,
                ..Default::default()
            }),
        }
    }

    fn data(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn enabled(&self) -> bool {
        self.data().prefs.settings.enabled
    }

    fn remember_guide(&self) {
        // A read-only disk should not make the guide reappear throughout this session.
        if self.save(|prefs| prefs.guide_seen = true).is_err() {
            self.data().prefs.guide_seen = true;
        }
    }

    // The summary and the detail card's temporary location never go to disk.
    fn save(&self, change: impl FnOnce(&mut Preferences)) -> Result<(), String> {
        let mut session = self.data();
        let mut prefs = session.prefs;
        change(&mut prefs);
        if !prefs.settings.remember_position {
            prefs.position = None;
        }
        let bytes = serde_json::to_vec(&prefs).map_err(|_| "无法保存悬浮窗设置")?;
        vault::atomic_write(&self.path, &bytes).map_err(|_| "无法保存悬浮窗设置")?;
        session.prefs = prefs;
        Ok(())
    }
}

#[tauri::command]
pub(crate) fn get_hud_settings(state: tauri::State<'_, State>) -> Settings {
    state.data().prefs.settings
}

#[tauri::command]
pub(crate) fn set_hud_settings(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    if !(50..=100).contains(&settings.opacity) {
        return Err("悬浮窗透明度必须在 50 到 100 之间".into());
    }
    let state = app.state::<State>();
    state.save(|p| p.settings = settings)?;
    if !settings.enabled {
        hide(&app);
        if let Some(window) = app.get_webview_window("hud") {
            let _ = window.destroy();
        }
        let mut data = state.data();
        data.ready = false;
        data.summary = None;
    } else if let Some(window) = app.get_webview_window("hud") {
        let _ = window.set_always_on_top(settings.always_on_top);
        let active = state.data().requested;
        if active {
            let _ = app.emit_to("hud", "hud-collapse", ());
            if resize(&window, View::Compact).is_err() {
                hide(&app);
            }
        }
    }
    let _ = app.state::<TrayState>().hud.set_enabled(settings.enabled);
    let _ = app.emit("hud-settings-changed", settings);
    Ok(settings)
}

#[tauri::command]
pub(crate) fn reset_hud_position(state: tauri::State<'_, State>) -> Result<(), String> {
    state.save(|p| p.position = None)?;
    state.data().anchor = None;
    Ok(())
}

#[tauri::command]
pub(crate) fn publish_hud(app: AppHandle, summary: Value) -> Result<(), String> {
    let state = app.state::<State>();
    if !state.enabled() {
        return Ok(());
    }
    state.data().summary = Some(summary.clone());
    app.emit_to("hud", "hud-summary", summary)
        .map_err(|_| "无法更新悬浮窗".into())
}

fn resize(window: &WebviewWindow, view: View) -> tauri::Result<()> {
    let state = window.state::<State>();
    let (settings, anchor) = {
        let data = state.data();
        (data.prefs.settings, data.anchor)
    };
    let anchor = layout::apply(window, settings, anchor, view)?;
    let mut data = state.data();
    data.view = view;
    data.anchor = Some(anchor);
    Ok(())
}

fn present(window: &WebviewWindow) {
    let app = window.app_handle();
    if !app.state::<State>().data().requested
        || app.state::<TrayState>().exiting.load(Ordering::SeqCst)
    {
        return;
    }
    let state = app.state::<State>();
    let view = state.data().prefs.initial_view();
    if resize(window, view).and_then(|_| window.show()).is_err() {
        hide(app);
    } else if view == View::Guide {
        state.remember_guide();
    }
}

fn builder(app: &AppHandle, settings: Settings) -> WebviewWindowBuilder<'_, tauri::Wry, AppHandle> {
    let (width, height) = layout::logical_size(settings.style, View::Compact);
    WebviewWindowBuilder::new(app, "hud", WebviewUrl::App("hud.html".into()))
        .title("Codex Account Hub · 悬浮窗")
        .inner_size(width, height)
        .visible(false)
        .focused(false)
        .transparent(true)
        .shadow(false)
        .decorations(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(settings.always_on_top)
        .disable_drag_drop_handler()
}

pub(crate) fn show(app: &AppHandle) {
    let state = app.state::<State>();
    let settings = {
        let mut data = state.data();
        if !data.prefs.settings.enabled || data.requested {
            return;
        }
        data.requested = true;
        data.anchor = data.prefs.position;
        data.prefs.settings
    };
    let _ = app.state::<TrayState>().hud.set_text("隐藏悬浮窗");
    if let Some(window) = app.get_webview_window("hud") {
        let ready = state.data().ready;
        if ready {
            present(&window);
        }
        return;
    }
    let generation = {
        let mut data = state.data();
        if data.creating {
            return;
        }
        data.ready = false;
        data.creating = true;
        data.generation += 1;
        data.generation
    };

    // WebView2 cannot be created synchronously in a window or menu callback. Build hidden
    // and wait for hud_init so a quick main-window restore cancels the pending reveal.
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let built = builder(&app, settings).build();
        let state = app.state::<State>();
        state.data().creating = false;
        match built {
            Ok(window) if !state.enabled() => {
                let _ = window.destroy();
            }
            Ok(window) => {
                // A broken page or failed listener registration must not strand an invisible
                // window. Only retire this generation, never a subsequent retry.
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    let app = window.app_handle().clone();
                    let _ = app.run_on_main_thread(move || {
                        let state = window.state::<State>();
                        let data = state.data();
                        if data.generation != generation || data.ready {
                            return;
                        }
                        drop(data);
                        hide(window.app_handle());
                        let _ = window.destroy();
                    });
                });
            }
            Err(_) => hide(&app),
        }
    });
}

pub(crate) fn hide(app: &AppHandle) {
    // Single-instance activation may arrive very early during startup.
    let Some(state) = app.try_state::<State>() else {
        return;
    };
    if !std::mem::take(&mut state.data().requested) {
        return;
    }
    if let Some(window) = app.get_webview_window("hud") {
        let _ = window.hide();
        let _ = app.emit_to("hud", "hud-collapse", ());
    }
    let _ = app.state::<TrayState>().hud.set_text("显示悬浮窗");
}

#[derive(Serialize)]
pub(crate) struct Initial {
    settings: Settings,
    summary: Option<Value>,
}

#[tauri::command]
pub(crate) fn hud_init(window: WebviewWindow) -> Initial {
    let state = window.state::<State>();
    state.data().ready = true;
    present(&window);
    let data = state.data();
    Initial {
        settings: data.prefs.settings,
        summary: data.summary.clone(),
    }
}

#[tauri::command]
pub(crate) fn hud_expand(window: WebviewWindow, expanded: bool) -> Result<(), String> {
    if !window.state::<State>().data().requested {
        return Ok(());
    }
    let view = if expanded {
        View::Detail
    } else {
        View::Compact
    };
    resize(&window, view).map_err(|_| "悬浮窗尺寸调整失败")?;
    if expanded {
        let _ = window.set_focus();
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn hud_open_main(app: AppHandle) {
    show_main_window(&app);
}

// Give the HUD a single opt-out command. Only the main window can set arbitrary preferences.
#[tauri::command]
pub(crate) fn hud_disable(app: AppHandle) -> Result<(), String> {
    let mut settings = app.state::<State>().data().prefs.settings;
    settings.enabled = false;
    set_hud_settings(app, settings).map(|_| ())
}

#[tauri::command]
pub(crate) fn hud_refresh(app: AppHandle) -> Result<(), String> {
    app.emit_to("main", "hud-refresh-requested", ())
        .map_err(|_| "无法请求刷新当前账号".into())
}

#[tauri::command]
pub(crate) fn hud_drag(window: WebviewWindow) -> Result<(), String> {
    let mut view = window.state::<State>().data().view;
    if view == View::Guide {
        // Keep the original compact anchor under the pointer during a first drag.
        view = View::Compact;
        resize(&window, view).map_err(|_| "无法收起悬浮窗引导")?;
        let _ = window.emit_to("hud", "hud-collapse", ());
    }
    window.start_dragging().map_err(|_| "无法移动悬浮窗")?;
    // On Windows start_dragging posts a non-client mouse message and returns immediately.
    // Only sample the final position once the native move loop has released the mouse.
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
            };
            while unsafe {
                GetAsyncKeyState(VK_LBUTTON.into()) < 0 || GetAsyncKeyState(VK_RBUTTON.into()) < 0
            } {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let app = window.app_handle().clone();
        let _ = app.run_on_main_thread(move || {
            let state = window.state::<State>();
            let Ok(pos) = window.outer_position() else {
                return;
            };
            let settings = {
                let data = state.data();
                if !data.requested || data.view != view {
                    return;
                }
                data.prefs.settings
            };
            if let Ok(anchor) = layout::after_drag(&window, settings, pos, view) {
                state.data().anchor = Some(anchor);
                if settings.remember_position {
                    let _ = state.save(|prefs| prefs.position = Some(anchor));
                }
            }
        });
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn hud_menu(window: WebviewWindow) -> Result<(), String> {
    context_menu(&window).map_err(|_| "无法打开悬浮窗菜单".into())
}

fn context_menu(window: &WebviewWindow) -> tauri::Result<()> {
    use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
    let (settings, can_refresh) = {
        let state = window.state::<State>();
        let data = state.data();
        let can_refresh = data
            .summary
            .as_ref()
            .and_then(|s| s["canRefresh"].as_bool())
            .unwrap_or(false);
        (data.prefs.settings, can_refresh)
    };
    let plain = |id, text, enabled| MenuItem::with_id(window, id, text, enabled, None::<&str>);
    let check =
        |id, text, checked| CheckMenuItem::with_id(window, id, text, true, checked, None::<&str>);
    let ball = check("hud-ball", "迷你悬浮球", settings.style == Style::Ball)?;
    let bar = check("hud-bar", "横向悬浮条", settings.style == Style::Bar)?;
    let menu = Menu::with_items(
        window,
        &[
            &plain("hud-open", "打开管理器", true)?,
            &plain("hud-refresh", "刷新当前账号", can_refresh)?,
            &PredefinedMenuItem::separator(window)?,
            &Submenu::with_items(window, "切换悬浮样式", true, &[&ball, &bar])?,
            &check("hud-top", "始终置顶", settings.always_on_top)?,
            &PredefinedMenuItem::separator(window)?,
            &plain("hud-hide", "暂时隐藏", true)?,
            &plain("hud-disable", "关闭悬浮窗功能", true)?,
        ],
    )?;
    window.popup_menu(&menu)
}

pub(crate) fn on_menu(app: &AppHandle, id: &str) {
    let state = app.state::<State>();
    let (mut settings, requested) = {
        let data = state.data();
        (data.prefs.settings, data.requested)
    };
    if !settings.enabled {
        return;
    }
    match id {
        "tray-hud" if requested => hide(app),
        "tray-hud" => {
            if let Some(main) = app.get_webview_window("main")
                && main.hide().is_ok()
            {
                show(app);
            }
        }
        "hud-hide" => hide(app),
        "hud-disable" => {
            if hud_disable(app.clone()).is_err()
                && let Some(window) = app.get_webview_window("hud")
                && resize(&window, View::Guide).is_ok()
            {
                let _ = app.emit_to("hud", "hud-disable-failed", ());
            }
        }
        "hud-open" => show_main_window(app),
        "hud-refresh" => {
            let _ = hud_refresh(app.clone());
        }
        "hud-ball" | "hud-bar" | "hud-top" => {
            match id {
                "hud-ball" => settings.style = Style::Ball,
                "hud-bar" => settings.style = Style::Bar,
                _ => settings.always_on_top = !settings.always_on_top,
            }
            let _ = set_hud_settings(app.clone(), settings);
        }
        _ => {}
    }
}

#[cfg(all(test, windows))]
mod native_test;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serialized_defaults_match_the_dashboard() {
        assert_eq!(
            serde_json::to_value(Settings::default()).unwrap(),
            json!({
                "enabled": true, "style": "ball", "alwaysOnTop": true,
                "snap": true, "opacity": 90, "rememberPosition": true
            })
        );
    }

    #[test]
    fn absent_preferences_show_the_guide_only_after_first_presentation() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::load(dir.path());
        assert!(state.enabled());
        assert_eq!(state.data().prefs.initial_view(), View::Guide);
        assert!(!state.path.exists());
        // Editing settings or returning to the dashboard before a pending window
        // loads must not count as viewing the guide.
        state.save(|p| p.settings.style = Style::Bar).unwrap();
        let reopened = State::load(dir.path());
        assert_eq!(reopened.data().prefs.initial_view(), View::Guide);
        reopened.remember_guide();
        assert_eq!(reopened.data().prefs.initial_view(), View::Compact);
        let persisted = State::load(dir.path());
        assert_eq!(persisted.data().prefs.initial_view(), View::Compact);
        assert_eq!(persisted.data().prefs.settings.style, Style::Bar);
        persisted.save(|p| p.settings.enabled = false).unwrap();
        let disabled = State::load(dir.path());
        assert!(!disabled.enabled());
        disabled.save(|p| p.settings.enabled = true).unwrap();
        assert_eq!(
            State::load(dir.path()).data().prefs.initial_view(),
            View::Compact
        );
    }

    #[test]
    fn old_files_without_guide_state_preserve_explicit_choices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hud-settings.json");
        for enabled in [false, true] {
            let old = json!({
                "settings": {"enabled":enabled, "style":"bar", "opacity":75, "snap":false},
                "position":{"x": -1200,"y":70}
            });
            std::fs::write(&path, old.to_string()).unwrap();
            let state = State::load(dir.path());
            let prefs = state.data().prefs;
            assert_eq!(prefs.settings.enabled, enabled);
            assert_eq!(prefs.settings.style, Style::Bar);
            assert_eq!(prefs.settings.opacity, 75);
            assert!(!prefs.settings.snap);
            assert_eq!(prefs.position, Some(Point::new(-1200, 70)));
            assert!(!prefs.guide_seen);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), old.to_string());
        }
    }

    #[test]
    fn persist_preferences_only_and_forget_coordinates_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::load(dir.path());
        state.data().summary = Some(json!({"label": "sample-private-label"}));
        state
            .save(|prefs| {
                prefs.settings.enabled = true;
                prefs.settings.style = Style::Bar;
                prefs.position = Some(Point::new(-32, 780));
            })
            .unwrap();
        assert!(
            !std::fs::read_to_string(&state.path)
                .unwrap()
                .contains("sample-private-label")
        );
        let restored = State::load(dir.path());
        assert!(restored.enabled());
        assert_eq!(restored.data().prefs.settings.style, Style::Bar);
        assert_eq!(restored.data().prefs.position, Some(Point::new(-32, 780)));
        assert!(!restored.data().requested);
        restored
            .save(|p| p.settings.remember_position = false)
            .unwrap();
        assert_eq!(State::load(dir.path()).data().prefs.position, None);
    }

    #[test]
    fn bad_preferences_fall_back_to_tray_and_failed_writes_do_not_change_state() {
        let dir = tempfile::tempdir().unwrap();
        for bytes in ["invalid", r#"{"settings":{"enabled":true,"opacity":0}}"#] {
            std::fs::write(dir.path().join("hud-settings.json"), bytes).unwrap();
            assert!(!State::load(dir.path()).enabled());
        }
        let state = State::load(&dir.path().join("hud-settings.json"));
        let before = state.enabled();
        assert!(state.save(|p| p.settings.enabled = !before).is_err());
        assert_eq!(state.enabled(), before);
        state.remember_guide();
        assert_eq!(state.data().prefs.initial_view(), View::Compact);
    }

    #[test]
    fn hud_core_capability_is_listen_only() {
        let acl: Value = serde_json::from_str(include_str!("../capabilities/hud.json")).unwrap();
        assert_eq!(acl["windows"], json!(["hud"]));
        assert_eq!(
            acl["permissions"],
            json!(["core:event:allow-listen", "core:event:allow-unlisten"])
        );
    }
}
