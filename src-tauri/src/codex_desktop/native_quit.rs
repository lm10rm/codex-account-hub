//! On Windows the desktop stays in the tray on WM_CLOSE. Use the application's
//! Quit accelerator once. Never acknowledge a confirmation dialog on its behalf.
use super::{CodexProcess, ExitError, activate, application_user_model_id, child_process};
use std::{mem::size_of, thread, time::Duration};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::BOOL,
};

const FOCUS_LOST: &str = "前台窗口已改变。请回到账号管理器重试，切换期间不要操作其他窗口。";
const WINDOW_CHANGED: &str = "Codex 主窗口已变化。请打开要使用的 Codex 窗口后重试。";
const INPUT_BUSY: &str = "检测到按键或鼠标仍被按住。请松开后重试。";
const NOT_READY: &str = "Codex 窗口尚未获得键盘焦点。请先打开 Codex 主窗口再重试。";
const ACTIVATION_DENIED: &str =
    "Windows 未允许激活 Codex 窗口。请先打开 Codex，再回到账号管理器重试。";

fn unavailable(message: &str) -> ExitError {
    ExitError::Unavailable(message.into())
}

fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

fn windows(pid: u32) -> Result<Vec<HWND>, ExitError> {
    struct Visible {
        pid: u32,
        handles: Vec<HWND>,
    }
    unsafe extern "system" fn collect(window: HWND, context: LPARAM) -> BOOL {
        // EnumWindows invokes this synchronously, while the local value is alive.
        let list = unsafe { &mut *(context as *mut Visible) };
        if owner(window) == list.pid && unsafe { IsWindowVisible(window) } != 0 {
            list.handles.push(window);
        }
        1
    }
    let mut list = Visible {
        pid,
        handles: vec![],
    };
    if unsafe { EnumWindows(Some(collect), &mut list as *mut Visible as LPARAM) } == 0 {
        return Err(unavailable("无法读取 Codex 窗口列表，请稍后重试。"));
    }
    Ok(list.handles)
}

fn class_is(window: HWND, expected: &str) -> bool {
    let mut name = [0; 64];
    let n = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
    name[..n as usize]
        .iter()
        .copied()
        .eq(expected.encode_utf16())
}

fn is_main(window: HWND, pid: u32) -> bool {
    owner(window) == pid
        && class_is(window, "Chrome_WidgetWin_1")
        && unsafe {
            IsWindowVisible(window) != 0
                && GetWindow(window, GW_OWNER).is_null()
                && GetWindowLongW(window, GWL_EXSTYLE) as u32
                    & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)
                    == 0
                && GetWindowTextLengthW(window) > 0
        }
}

pub(super) fn check_dialog(pid: u32) -> Result<(), ExitError> {
    for window in windows(pid)? {
        if class_is(window, "#32770")
            || (is_main(window, pid)
                && unsafe {
                    let popup = GetLastActivePopup(window);
                    IsWindowEnabled(window) == 0
                        || (!popup.is_null() && popup != window && IsWindowVisible(popup) != 0)
                })
        {
            return Err(ExitError::Unavailable(
                "请先处理 Codex 窗口中的确认或对话框，然后重试正常退出。".into(),
            ));
        }
    }
    Ok(())
}

fn verify_process(main: &CodexProcess) -> Result<(), ExitError> {
    if child_process::desktop_running(&main.identity)?
        && application_user_model_id(main.pid).as_ref() == Some(&main.app_id)
    {
        Ok(())
    } else {
        Err(unavailable("Codex 进程已变化。请确认桌面端状态后重试。"))
    }
}

fn input_clear() -> bool {
    [
        VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_Q, VK_RETURN, VK_LBUTTON, VK_RBUTTON,
        VK_MBUTTON,
    ]
    .iter()
    .all(|&key| unsafe { GetAsyncKeyState(i32::from(key)) >= 0 })
}

fn check_focus(target: HWND, pid: u32) -> Result<(), &'static str> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let blocked = GUI_INMENUMODE | GUI_INMOVESIZE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE;
    unsafe {
        if GetGUIThreadInfo(0, &mut info) == 0 {
            return Err("无法读取 Windows 焦点状态。请在交互式桌面上重试。");
        }
        if info.flags & blocked != 0 || !info.hwndCapture.is_null() {
            return Err("窗口正在处理菜单或鼠标操作。请关闭菜单并松开鼠标后重试。");
        }
        if info.hwndActive != target
            || info.hwndFocus.is_null()
            || GetAncestor(info.hwndFocus, GA_ROOT) != target
            || IsWindowEnabled(target) == 0
            || IsIconic(target) != 0
        {
            return Err(NOT_READY);
        }
        if !is_main(target, pid) {
            return Err(WINDOW_CHANGED);
        }
        if !input_clear() {
            return Err(INPUT_BUSY);
        }
        if GetForegroundWindow() != target {
            return Err(FOCUS_LOST);
        }
    }
    Ok(())
}

enum View<W> {
    Waiting(&'static str),
    Tray,
    Minimized(W),
    Background(W),
    Foreground(W, Result<(), &'static str>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Request<W> {
    Wake,
    Restore(W),
    Focus(W),
}

fn observe(pid: u32, pinned: Option<HWND>) -> Result<View<HWND>, ExitError> {
    check_dialog(pid)?;
    let foreground = unsafe { GetForegroundWindow() };
    match owner(foreground) {
        0 => return Ok(View::Waiting(NOT_READY)),
        current if current == pid => {
            if !is_main(foreground, pid) {
                return Ok(View::Waiting("请先在 Codex 中切回主窗口，再重试正常退出。"));
            }
            return Ok(View::Foreground(foreground, check_focus(foreground, pid)));
        }
        current if current == std::process::id() => {}
        _ => return Err(unavailable(FOCUS_LOST)),
    }
    if !input_clear() {
        return Ok(View::Waiting(INPUT_BUSY));
    }
    let target = match pinned {
        Some(w) if is_main(w, pid) => w,
        Some(_) => return Err(unavailable(WINDOW_CHANGED)),
        None => {
            let Some(w) = windows(pid)?
                .into_iter()
                .filter(|&w| is_main(w, pid))
                .min_by_key(|&w| unsafe { IsIconic(w) != 0 })
            else {
                return Ok(View::Tray);
            };
            w
        }
    };
    Ok(if unsafe { IsIconic(target) } != 0 {
        View::Minimized(target)
    } else {
        View::Background(target)
    })
}

// Each tick is 75 ms. A successful Windows request is not evidence of focus.
// Keep checking the same window and require 150 ms of stable focus before returning.
fn wait_for_focus<W: Copy + Eq>(
    mut observe: impl FnMut(Option<W>) -> Result<View<W>, ExitError>,
    mut request: impl FnMut(Request<W>) -> Result<bool, ExitError>,
    mut pause: impl FnMut(),
) -> Result<W, ExitError> {
    let mut pinned = None;
    let mut woke = false;
    let mut restoring = false;
    let mut attempts = 0;
    let mut next = 0;
    let mut stable = 0;
    let mut reason = NOT_READY;
    for tick in 0..60 {
        if tick > 0 {
            pause();
        }
        let view = observe(pinned)?;
        if let View::Minimized(w) | View::Background(w) | View::Foreground(w, _) = view
            && *pinned.get_or_insert(w) != w
        {
            return Err(unavailable(WINDOW_CHANGED));
        }
        if !matches!(view, View::Foreground(_, Ok(()))) {
            stable = 0;
        }
        match view {
            View::Waiting(message) => reason = message,
            View::Tray => {
                if !woke {
                    request(Request::Wake)?;
                    woke = true;
                }
                reason = "从托盘唤起 Codex 后仍未找到主窗口。请打开主窗口后重试。";
            }
            View::Minimized(w) => {
                // SW_RESTORE is asynchronous. Never activate a still-minimized window.
                if !restoring {
                    if !request(Request::Restore(w))? {
                        return Err(unavailable(
                            "无法还原最小化的 Codex 窗口。请手动还原后重试。",
                        ));
                    }
                    restoring = true;
                }
                reason = "Codex 窗口还原超时。请手动还原后重试。";
            }
            View::Background(w) => {
                if attempts < 4 && tick >= next {
                    let accepted = request(Request::Focus(w))?;
                    attempts += 1;
                    next = tick + if accepted { 8 } else { 4 };
                    reason = if accepted {
                        "Codex 窗口未能保持在前台。请保持账号管理器在前台重试。"
                    } else {
                        ACTIVATION_DENIED
                    };
                }
            }
            View::Foreground(_, Err(message)) => reason = message,
            View::Foreground(w, Ok(())) => {
                stable += 1;
                if stable == 3 {
                    return Ok(w);
                }
                reason = NOT_READY;
            }
        }
    }
    Err(unavailable(reason))
}

fn focus(main: &CodexProcess) -> Result<HWND, ExitError> {
    verify_process(main)?;
    wait_for_focus(
        |pinned| observe(main.pid, pinned),
        |request| {
            verify_process(main)?;
            check_dialog(main.pid)?;
            if let Request::Restore(w) | Request::Focus(w) = request
                && !is_main(w, main.pid)
            {
                return Err(unavailable(WINDOW_CHANGED));
            }
            let current = owner(unsafe { GetForegroundWindow() });
            // The previous asynchronous request can finish during verification.
            // Observe again before doing anything to the newly active window.
            if current == main.pid {
                return Ok(true);
            }
            if current != std::process::id() {
                return Err(unavailable(FOCUS_LOST));
            }
            if !input_clear() {
                return Err(unavailable(INPUT_BUSY));
            }
            match request {
                Request::Wake => activate(&main.app_id)
                    .map(|_| true)
                    .map_err(|_| unavailable("无法从托盘唤起 Codex。请手动打开后重试。")),
                Request::Restore(w) => Ok(unsafe { ShowWindowAsync(w, SW_RESTORE) } != 0),
                Request::Focus(w) => Ok(unsafe { IsIconic(w) == 0 && SetForegroundWindow(w) != 0 }),
            }
        },
        || thread::sleep(Duration::from_millis(75)),
    )
}

fn key(code: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                ..Default::default()
            },
        },
    }
}

fn quit_if_idle<W>(
    idle: impl Fn() -> Result<(), ExitError>,
    focus: impl FnOnce() -> Result<W, ExitError>,
    verify_focus: impl FnOnce(W) -> Result<(), ExitError>,
    mut send: impl FnMut(&[INPUT]) -> usize,
) -> Result<(), ExitError> {
    idle()?;
    let target = focus()?;
    // A new task may have started while restoring a minimized or tray window.
    idle()?;
    let keys = [
        key(VK_CONTROL, false),
        key(VK_Q, false),
        key(VK_Q, true),
        key(VK_CONTROL, true),
    ];
    verify_focus(target)?;
    match send(&keys) {
        4 => return Ok(()),
        // If Windows accepted a partial sequence, release only the keys we
        // pressed. Never send a second key-down or try a different window.
        1 | 3 => {
            send(&keys[3..]);
        }
        2 => {
            send(&keys[2..]);
        }
        _ => {}
    }
    Err(unavailable(
        "Windows 未完整发送退出快捷键。请从系统托盘退出 Codex 后重试。",
    ))
}

pub(super) fn request(
    main: &CodexProcess,
    idle: impl Fn() -> Result<(), ExitError>,
) -> Result<(), ExitError> {
    quit_if_idle(
        idle,
        || {
            let target = focus(main)?;
            // Identity checks may have to wait. Check activity again afterwards.
            verify_process(main)?;
            Ok(target)
        },
        |target| {
            check_dialog(main.pid)?;
            // SendInput is global. Check the exact foreground handle last and insert
            // the whole shortcut in one batch. Never target just the last active app.
            check_focus(target, main.pid).map_err(unavailable)
        },
        |keys| unsafe {
            SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) as usize
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn key_events(keys: &[INPUT]) -> Vec<(u16, u32)> {
        keys.iter()
            .map(|key| {
                assert_eq!(key.r#type, INPUT_KEYBOARD);
                let keyboard = unsafe { key.Anonymous.ki };
                (keyboard.wVk, keyboard.dwFlags)
            })
            .collect()
    }

    #[test]
    fn waits_for_restore_and_retries_a_denied_activation_on_the_same_window() {
        let tick = Cell::new(0);
        let mut requests = vec![];
        let result = wait_for_focus(
            |pinned| {
                assert_eq!(pinned, (tick.get() > 2).then_some(7));
                Ok(match tick.get() {
                    0..=1 => View::Tray,
                    2..=4 => View::Minimized(7),
                    5..=9 => View::Background(7),
                    10 => View::Foreground(7, Err(NOT_READY)),
                    _ => View::Foreground(7, Ok(())),
                })
            },
            |request| {
                requests.push((tick.get(), request));
                Ok(tick.get() != 5)
            },
            || tick.set(tick.get() + 1),
        );
        assert_eq!(result, Ok(7));
        assert_eq!(tick.get(), 13);
        assert_eq!(
            requests,
            [
                (0, Request::Wake),
                (2, Request::Restore(7)),
                (5, Request::Focus(7)),
                (9, Request::Focus(7)),
            ]
        );
    }

    #[test]
    fn accepted_activation_still_requires_stable_keyboard_focus() {
        let tick = Cell::new(0);
        let mut requests = vec![];
        let result = wait_for_focus(
            |_| {
                Ok(match tick.get() {
                    0..=8 => View::Background(7),
                    11 => View::Foreground(7, Err(INPUT_BUSY)),
                    _ => View::Foreground(7, Ok(())),
                })
            },
            |request| {
                requests.push((tick.get(), request));
                Ok(true)
            },
            || tick.set(tick.get() + 1),
        );
        assert_eq!(result, Ok(7));
        assert_eq!(tick.get(), 14);
        assert_eq!(requests, [(0, Request::Focus(7)), (8, Request::Focus(7))]);
    }

    #[test]
    fn repeated_denial_stops_without_sending_quit() {
        let mut attempts = 0;
        let result = quit_if_idle(
            || Ok(()),
            || {
                wait_for_focus(
                    |_| Ok(View::Background(7)),
                    |request| {
                        assert_eq!(request, Request::Focus(7));
                        attempts += 1;
                        Ok(false)
                    },
                    || {},
                )
            },
            |_| panic!(),
            |_| panic!(),
        );
        assert_eq!(result, Err(unavailable(ACTIVATION_DENIED)));
        assert_eq!(attempts, 4);
    }

    #[test]
    fn never_activates_a_window_that_stays_minimized() {
        for accepted in [true, false] {
            let mut requests = vec![];
            let result = wait_for_focus(
                |_| Ok(View::Minimized(42)),
                |request| {
                    requests.push(request);
                    Ok(accepted)
                },
                || {},
            );
            assert_eq!(requests, [Request::Restore(42)]);
            assert!(matches!(result, Err(ExitError::Unavailable(message))
                if message.contains("还原") && message.contains("超时") == accepted));
        }
    }

    #[test]
    fn window_replacement_or_foreign_foreground_prevents_further_activation() {
        for replaced in [true, false] {
            let mut requests = vec![];
            let result = wait_for_focus(
                |pinned| match pinned {
                    None => Ok(View::Background(7)),
                    Some(_) if replaced => Ok(View::Foreground(8, Ok(()))),
                    Some(_) => Err(unavailable(FOCUS_LOST)),
                },
                |request| {
                    requests.push(request);
                    Ok(true)
                },
                || {},
            );
            assert_eq!(requests, [Request::Focus(7)]);
            assert_eq!(
                result,
                Err(unavailable(if replaced {
                    WINDOW_CHANGED
                } else {
                    FOCUS_LOST
                }))
            );
        }
    }

    #[test]
    fn idle_desktop_receives_one_complete_quit_without_an_extra_confirmation() {
        let checks = Cell::new(0);
        let mut calls = 0;
        quit_if_idle(
            || {
                checks.set(checks.get() + 1);
                Ok(())
            },
            || Ok(42),
            |window| {
                assert_eq!(window, 42);
                Ok(())
            },
            |keys| {
                calls += 1;
                assert_eq!(checks.get(), 2);
                assert_eq!(
                    key_events(keys),
                    [
                        (VK_CONTROL, 0),
                        (VK_Q, 0),
                        (VK_Q, KEYEVENTF_KEYUP),
                        (VK_CONTROL, KEYEVENTF_KEYUP)
                    ]
                );
                keys.len()
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
    }

    #[test]
    fn active_or_unknown_desktop_never_activates_or_sends_keys() {
        for busy in [true, false] {
            let result = quit_if_idle::<()>(
                || {
                    Err(if busy {
                        ExitError::Busy
                    } else {
                        unavailable(NOT_READY)
                    })
                },
                || panic!(),
                |_| panic!(),
                |_| panic!(),
            );
            assert!(result.is_err());
        }
    }

    #[test]
    fn a_new_task_or_focus_change_aborts_before_input() {
        let working = Cell::new(false);
        let result = quit_if_idle(
            || {
                if working.get() {
                    Err(ExitError::Busy)
                } else {
                    Ok(())
                }
            },
            || {
                working.set(true);
                Ok(())
            },
            |_| panic!(),
            |_| panic!(),
        );
        assert_eq!(result, Err(ExitError::Busy));
        let result = quit_if_idle(
            || Ok(()),
            || Ok(7),
            |_| Err(unavailable(FOCUS_LOST)),
            |_| panic!(),
        );
        assert!(matches!(result, Err(ExitError::Unavailable(_))));
    }

    #[test]
    fn partial_input_only_releases_pressed_keys() {
        for n in 0..4 {
            let mut batches = vec![];
            let result = quit_if_idle(
                || Ok(()),
                || Ok(()),
                |_| Ok(()),
                |keys| {
                    batches.push(key_events(keys));
                    if batches.len() == 1 { n } else { keys.len() }
                },
            );
            assert!(matches!(result, Err(ExitError::Unavailable(_))));
            if n == 0 {
                assert_eq!(batches.len(), 1);
            } else {
                assert_eq!(batches.len(), 2);
                assert_eq!(batches[1], batches[0][if n == 2 { 2 } else { 3 }..]);
            }
        }
    }

    #[test]
    #[ignore = "read-only, requires a visible Codex main window"]
    fn recognizes_installed_desktop_window_without_activating_it() {
        let processes = super::super::discover_processes().unwrap();
        let main = super::super::primary(&processes).unwrap();
        verify_process(main).unwrap();
        check_dialog(main.pid).unwrap();
        let windows = windows(main.pid).unwrap();
        assert!(windows.iter().any(|&w| is_main(w, main.pid)));
        let current = unsafe { GetForegroundWindow() };
        if owner(current) == main.pid {
            check_focus(current, main.pid).unwrap();
        }
    }
}
