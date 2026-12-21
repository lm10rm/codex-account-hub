use crate::child_process::{self, Identity};
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

mod activity;
mod native_quit;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartOutcome {
    pub was_running: bool,
    pub processes_closed: usize,
}

#[derive(Debug)]
pub struct Closed {
    app_id: String,
    count: usize,
}

impl Closed {
    pub fn was_running(&self) -> bool {
        self.count > 0
    }
    pub fn count(&self) -> usize {
        self.count
    }
}

#[derive(Debug, PartialEq)]
pub enum ExitError {
    Busy,
    Unavailable(String),
    TimedOut,
    Failed(String),
}

impl From<String> for ExitError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Restart,
    Detach { account_id: String },
    Switch { account_id: String, offline: bool },
}

struct PendingClose {
    action: Action,
    main: Identity,
    observed: Vec<Identity>,
    since: Instant,
}

impl PendingClose {
    fn matches(&self, action: &Action) -> bool {
        &self.action == action && self.since.elapsed() <= Duration::from_secs(120)
    }
}

#[derive(Default)]
pub struct ExitController(Mutex<Option<PendingClose>>);

impl ExitController {
    // Called under the hub's exclusive operation lock. Never let a second IPC request
    // reinterpret a previous timeout as permission to stop a newly opened instance.
    pub fn close(&self, action: Action, force: bool) -> Result<Closed, ExitError> {
        let mut pending = self
            .0
            .lock()
            .map_err(|_| ExitError::Failed("无法核对退出确认，请重试".into()))?;
        let previous = pending.take();
        let mut probe = child_process::DesktopProbe::default();
        let initial = probe.scan(process_snapshot)?;
        let count = initial.len();
        let app_id = initial
            .first()
            .map(|p| p.app_id.clone())
            .unwrap_or_else(|| format!("{}!App", crate::runtime::PACKAGE_FAMILY));
        if !initial.is_empty() {
            let home = std::path::PathBuf::from(crate::runtime::codex_home()?);
            if force {
                let permit = previous.filter(|p| p.matches(&action)).ok_or_else(|| {
                    ExitError::Failed("退出确认已失效，请重新尝试正常退出 Codex".into())
                })?;
                verify_remaining(&permit.observed, &initial)?;
                // A task or a native confirmation can appear while the hub's dialog is open.
                check_idle(&home, &permit.main)?;
                native_quit::check_dialog(permit.main.pid)?;
                force_remaining(
                    &permit.observed,
                    initial,
                    || probe.scan(process_snapshot),
                    child_process::stop_confirmed_desktop,
                    pause,
                )?;
            } else {
                let main = primary(&initial)?;
                let idle = || check_idle(&home, &main.identity);
                native_quit::request(main, idle)?;
                // A user can cancel the application's own Quit dialog. That is
                // not a hang, and must not offer to bypass the cancellation.
                let mut dialog = Ok(());
                let remaining = wait_for_exit(
                    count,
                    || {
                        let processes = probe.scan(process_snapshot)?;
                        if dialog.is_ok() && processes.iter().any(|p| p.identity == main.identity) {
                            dialog = native_quit::check_dialog(main.pid);
                        }
                        Ok(processes)
                    },
                    pause,
                )?;
                if !remaining.is_empty() {
                    dialog?;
                    idle()?;
                    let observed = initial
                        .iter()
                        .map(|p| p.identity.clone())
                        .collect::<Vec<_>>();
                    verify_remaining(&observed, &remaining)?;
                    *pending = Some(PendingClose {
                        action,
                        main: main.identity.clone(),
                        observed: remaining.into_iter().map(|p| p.identity).collect(),
                        since: Instant::now(),
                    });
                    return Err(ExitError::TimedOut);
                }
                // A missing entry alone is not enough if a known process temporarily
                // fails its application ID lookup while exiting.
                for process in &initial {
                    if probe.capture(process.pid)?.as_ref() == Some(&process.identity) {
                        return Err(ExitError::Failed(
                            "无法确认 Codex 已退出，请手动退出后重试".into(),
                        ));
                    }
                }
            }
        }
        ensure_stopped()?;
        Ok(Closed { app_id, count })
    }
}

fn primary(processes: &[CodexProcess]) -> Result<&CodexProcess, ExitError> {
    let mut roots = processes
        .iter()
        .filter(|p| !processes.iter().any(|q| q.pid == p.parent_pid));
    match (roots.next(), roots.next()) {
        (Some(main), None) => Ok(main),
        _ => Err(ExitError::Unavailable(
            "无法唯一确定 Codex 主窗口，请手动退出 Codex 后重试。".into(),
        )),
    }
}

fn check_idle(home: &std::path::Path, main: &Identity) -> Result<(), ExitError> {
    let started = main.started_ms().ok_or_else(|| {
        ExitError::Unavailable("无法核实 Codex 本次启动时间，请手动退出后重试。".into())
    })?;
    activity::check(home, started)
}

fn pause() {
    std::thread::sleep(Duration::from_millis(200));
}

// Native Quit flushes desktop state and may take over 10 seconds. Poll once
// after the last sleep and return immediately on a clean exit.
fn wait_for_exit(
    mut previous: usize,
    mut discover: impl FnMut() -> Result<Vec<CodexProcess>, String>,
    mut sleep: impl FnMut(),
) -> Result<Vec<CodexProcess>, String> {
    let mut deadline = 60;
    let mut tick = 0;
    loop {
        let remaining = discover()?;
        if remaining.len() < previous {
            deadline = deadline.max((tick + 10).min(70));
        }
        if remaining.is_empty() || tick >= deadline {
            return Ok(remaining);
        }
        previous = remaining.len();
        sleep();
        tick += 1;
    }
}

fn verify_remaining(approved: &[Identity], remaining: &[CodexProcess]) -> Result<(), String> {
    if remaining.iter().any(|p| !approved.contains(&p.identity)) {
        return Err("Codex 进程已变化，已停止操作。请确认当前窗口后重试。".into());
    }
    Ok(())
}

// The main process frequently takes all of its helpers down when it exits.
// Give them time to exit before opening any helper with termination rights.
fn force_remaining(
    approved: &[Identity],
    mut remaining: Vec<CodexProcess>,
    mut discover: impl FnMut() -> Result<Vec<CodexProcess>, String>,
    mut stop: impl FnMut(&Identity) -> Result<(), String>,
    mut sleep: impl FnMut(),
) -> Result<(), String> {
    verify_remaining(approved, &remaining)?;
    let mut stopped_parent = false;
    for process in &remaining {
        if remaining.iter().any(|p| p.parent_pid == process.pid)
            && !remaining.iter().any(|p| p.pid == process.parent_pid)
        {
            stop(&process.identity)?;
            stopped_parent = true;
        }
    }
    if stopped_parent {
        for _ in 0..5 {
            sleep();
            remaining = discover()?;
            verify_remaining(approved, &remaining)?;
            if remaining.is_empty() {
                return Ok(());
            }
        }
    }
    for process in &remaining {
        stop(&process.identity)?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn ensure_stopped() -> Result<(), String> {
    if discover_processes()?.is_empty() {
        Ok(())
    } else {
        Err("检测到新的 Codex 进程，已取消写入，请重试".into())
    }
}

#[cfg(windows)]
fn activate(app_id: &str) -> Result<(), String> {
    let explorer =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("无法定位 Windows 目录")?)
            .join("explorer.exe");
    let mut command = std::process::Command::new(explorer);
    command
        .arg(format!("shell:AppsFolder\\{app_id}"))
        .creation_flags_no_window();
    command
        .spawn()
        .map_err(|error| format!("无法启动 Codex：{error}"))?;
    Ok(())
}

#[cfg(windows)]
pub fn launch(closed: Closed) -> Result<RestartOutcome, String> {
    activate(&closed.app_id)?;
    wait_for_start(
        || {
            discover_processes()
                .map(|processes| processes.iter().any(|p| p.app_id == closed.app_id))
        },
        || std::thread::sleep(std::time::Duration::from_millis(500)),
        30,
    )?;
    Ok(RestartOutcome {
        was_running: closed.count > 0,
        processes_closed: closed.count,
    })
}

fn wait_for_start(
    mut running: impl FnMut() -> Result<bool, String>,
    mut pause: impl FnMut(),
    attempts: usize,
) -> Result<(), String> {
    for _ in 0..attempts {
        if running()? {
            return Ok(());
        }
        pause();
    }
    Err("启动请求已发送，但未检测到 Codex 进程，请重试启动或从开始菜单打开".into())
}

#[cfg(windows)]
#[derive(Clone, Debug)]
struct CodexProcess {
    pid: u32,
    parent_pid: u32,
    identity: crate::child_process::Identity,
    app_id: String,
}

#[cfg(windows)]
fn discover_processes() -> Result<Vec<CodexProcess>, String> {
    child_process::DesktopProbe::default().scan(process_snapshot)
}

#[cfg(windows)]
fn process_snapshot(probe: &mut child_process::DesktopProbe) -> Result<Vec<CodexProcess>, String> {
    use std::mem::size_of;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err("无法枚举 Windows 进程".to_string());
    }
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };

    let mut result = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while has_entry {
        let end = entry
            .szExeFile
            .iter()
            .position(|character| *character == 0)
            .unwrap_or(entry.szExeFile.len());
        let executable = String::from_utf16_lossy(&entry.szExeFile[..end]);
        if (executable.eq_ignore_ascii_case("ChatGPT.exe")
            || executable.eq_ignore_ascii_case("Codex.exe"))
            && let Some(app_id) = application_user_model_id(entry.th32ProcessID)
            && app_id == format!("{}!App", crate::runtime::PACKAGE_FAMILY)
            && let Some(identity) = probe.capture(entry.th32ProcessID)?
            && std::path::Path::new(&identity.image)
                .parent()
                .and_then(|d| d.file_name())
                .is_some_and(|d| d.eq_ignore_ascii_case("app"))
            && application_user_model_id(entry.th32ProcessID).as_ref() == Some(&app_id)
        {
            result.push(CodexProcess {
                pid: entry.th32ProcessID,
                parent_pid: entry.th32ParentProcessID,
                identity,
                app_id,
            });
        }
        has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    if unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
        return Err("Windows 进程列表读取中断，请重试".into());
    }
    Ok(result)
}

#[cfg(windows)]
fn application_user_model_id(pid: u32) -> Option<String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }

    let mut length = 0u32;
    let first = unsafe { GetApplicationUserModelId(process, &mut length, ptr::null_mut()) };
    if first != ERROR_INSUFFICIENT_BUFFER || length == 0 {
        unsafe { CloseHandle(process) };
        return None;
    }
    let mut buffer = vec![0u16; length as usize];
    let second = unsafe { GetApplicationUserModelId(process, &mut length, buffer.as_mut_ptr()) };
    unsafe { CloseHandle(process) };
    if second != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}

#[cfg(windows)]
trait CommandWindowsExt {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

#[cfg(windows)]
impl CommandWindowsExt for std::process::Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x08000000);
        self
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn process(pid: u32, parent_pid: u32) -> CodexProcess {
        CodexProcess {
            pid,
            parent_pid,
            identity: serde_json::from_value(serde_json::json!({
                "pid": pid, "created": 100, "image": "fixture.exe"
            }))
            .unwrap(),
            app_id: "fixture".into(),
        }
    }

    #[test]
    fn requires_one_root_and_uses_its_windows_creation_time() {
        let mut root = process(1, 0);
        root.identity = serde_json::from_value(serde_json::json!({
            "pid": 1, "created": 116_444_736_012_345_678_u64, "image": "fixture.exe"
        }))
        .unwrap();
        let tree = [process(3, 2), root, process(2, 1)];
        assert_eq!(primary(&tree).unwrap().identity.started_ms(), Some(1234));
        assert!(primary(&[process(1, 0), process(2, 0)]).is_err());
        assert!(primary(&[process(1, 2), process(2, 1)]).is_err());
        assert!(process(1, 0).identity.started_ms().is_none());
    }

    #[test]
    fn graceful_exit_checks_the_deadline_and_waits_for_late_helpers() {
        for last_tick in [0, 40, 46, 60, 66] {
            let mut tick = 0;
            let mut pauses = 0;
            let remaining = wait_for_exit(
                2,
                || {
                    let now = tick;
                    tick += 1;
                    Ok(if now >= last_tick {
                        vec![]
                    } else if now >= 59 && last_tick > 60 {
                        vec![process(2, 1)]
                    } else {
                        vec![process(1, 0), process(2, 1)]
                    })
                },
                || pauses += 1,
            )
            .unwrap();
            assert!(remaining.is_empty());
            assert_eq!(pauses, last_tick);
        }
    }

    #[test]
    fn resident_desktop_times_out_and_failed_inspection_never_counts_as_exit() {
        let mut pauses = 0;
        let remaining = wait_for_exit(1, || Ok(vec![process(1, 0)]), || pauses += 1).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(pauses, 60);
        assert!(wait_for_exit(1, || Err("fixture".into()), || panic!()).is_err());
    }

    #[test]
    fn confirmation_is_scoped_to_the_action_account_and_mode() {
        let switch = |id: &str, offline| Action::Switch {
            account_id: id.into(),
            offline,
        };
        let mut pending = PendingClose {
            action: switch("a", true),
            main: process(1, 0).identity,
            observed: vec![process(1, 0).identity],
            since: Instant::now(),
        };
        assert!(pending.matches(&switch("a", true)));
        assert!(!pending.matches(&Action::Restart));
        assert!(!pending.matches(&switch("b", true)));
        assert!(!pending.matches(&switch("a", false)));
        pending.since -= Duration::from_secs(121);
        assert!(!pending.matches(&switch("a", true)));
    }

    #[test]
    fn confirmed_close_stops_parent_first_and_skips_helpers_that_exit() {
        let app = process(1, 0);
        let child = process(2, 1);
        let approved = [app.identity.clone(), child.identity.clone()];
        for helper_lingers in [false, true] {
            let mut stopped = vec![];
            force_remaining(
                &approved,
                vec![child.clone(), app.clone()],
                || {
                    Ok(if helper_lingers {
                        vec![child.clone()]
                    } else {
                        vec![]
                    })
                },
                |id| {
                    stopped.push(id.pid);
                    Ok(())
                },
                || {},
            )
            .unwrap();
            assert_eq!(stopped, if helper_lingers { vec![1, 2] } else { vec![1] });
        }
    }

    #[test]
    fn changed_process_set_aborts_before_termination_and_during_drain() {
        let app = process(1, 0);
        let child = process(2, 1);
        let mut changed = child.clone();
        changed.identity.image = "replacement.exe".into();
        let approved = [app.identity.clone(), child.identity.clone()];
        assert!(
            force_remaining(
                &approved,
                vec![app.clone(), changed.clone()],
                || panic!(),
                |_| panic!(),
                || panic!()
            )
            .is_err()
        );
        let mut stopped = vec![];
        assert!(
            force_remaining(
                &approved,
                vec![app, child],
                || Ok(vec![changed.clone()]),
                |id| {
                    stopped.push(id.pid);
                    Ok(())
                },
                || {}
            )
            .is_err()
        );
        assert_eq!(stopped, [1]);
    }

    #[test]
    fn verifies_launch_instead_of_only_accepting_shell_request() {
        assert!(wait_for_start(|| Ok(false), || {}, 3).is_err());
        let mut polls = 0;
        assert!(
            wait_for_start(
                || {
                    polls += 1;
                    Ok(polls == 2)
                },
                || {},
                3
            )
            .is_ok()
        );
        assert!(wait_for_start(|| Err("fixture discovery failure".into()), || {}, 3).is_err());
    }

    #[test]
    #[ignore = "requires a running Codex desktop app"]
    fn detects_running_codex_desktop_without_touching_it() {
        let processes = discover_processes().unwrap();
        assert!(!processes.is_empty());
        assert!(
            processes
                .iter()
                .all(|process| process.app_id.starts_with("OpenAI.Codex_"))
        );
    }
}
