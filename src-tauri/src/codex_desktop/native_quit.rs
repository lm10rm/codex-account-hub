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

fn unavailable() -> ExitError {
    ExitError::Unavailable(
        "无法安全激活 Codex 窗口。请保持账号管理器在前台重试，或从系统托盘退出 Codex 后重试。"
            .into(),
    )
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
        return Err(unavailable());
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
        Err(unavailable())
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

fn foreground_ok(target: HWND, pid: u32) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let blocked = GUI_INMENUMODE | GUI_INMOVESIZE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE;
    unsafe {
        GetGUIThreadInfo(0, &mut info) != 0
            && info.flags & blocked == 0
            && info.hwndCapture.is_null()
            && info.hwndActive == target
            && !info.hwndFocus.is_null()
            && GetAncestor(info.hwndFocus, GA_ROOT) == target
            && IsWindowEnabled(target) != 0
            && IsIconic(target) == 0
            && is_main(target, pid)
            && input_clear()
            && GetForegroundWindow() == target
    }
}

fn focus(main: &CodexProcess) -> Result<HWND, ExitError> {
    let hub = std::process::id();
    let mut activated = false;
    let mut requested = None;
    // Do not take focus back from a different application. If only the tray
    // process remains, ask the package to show its window and pin the original PID.
    for _ in 0..40 {
        let foreground = unsafe { GetForegroundWindow() };
        let current = owner(foreground);
        if current != hub && current != main.pid && current != 0 {
            return Err(unavailable());
        }
        check_dialog(main.pid)?;
        if current == main.pid && is_main(foreground, main.pid) {
            if requested.is_some_and(|window| window != foreground) {
                return Err(unavailable());
            }
            if foreground_ok(foreground, main.pid) {
                return Ok(foreground);
            }
        } else if current == hub && input_clear() {
            let target = windows(main.pid)?
                .into_iter()
                .find(|&w| is_main(w, main.pid));
            if let Some(window) = target {
                if requested.is_none() {
                    verify_process(main)?;
                    if owner(unsafe { GetForegroundWindow() }) != hub || !is_main(window, main.pid)
                    {
                        return Err(unavailable());
                    }
                    if unsafe { IsIconic(window) } != 0 {
                        unsafe { ShowWindowAsync(window, SW_RESTORE) };
                    }
                    unsafe { SetForegroundWindow(window) };
                    requested = Some(window);
                }
            } else if !activated {
                verify_process(main)?;
                activate(&main.app_id)?;
                activated = true;
            }
        }
        thread::sleep(Duration::from_millis(75));
    }
    Err(unavailable())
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
    Err(unavailable())
}

pub(super) fn request(
    main: &CodexProcess,
    idle: impl Fn() -> Result<(), ExitError>,
) -> Result<(), ExitError> {
    quit_if_idle(
        idle,
        || {
            verify_process(main)?;
            let target = focus(main)?;
            // Let the activated tray window attach its menu and process mouse-up.
            thread::sleep(Duration::from_millis(150));
            Ok(target)
        },
        |target| {
            verify_process(main)?;
            check_dialog(main.pid)?;
            // SendInput is global. Check the exact foreground handle last and insert
            // the whole shortcut in one batch. Never target just the last active app.
            foreground_ok(target, main.pid)
                .then_some(())
                .ok_or_else(unavailable)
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
                || Err(if busy { ExitError::Busy } else { unavailable() }),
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
        let result = quit_if_idle(|| Ok(()), || Ok(7), |_| Err(unavailable()), |_| panic!());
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
            assert!(foreground_ok(current, main.pid));
        }
    }
}
