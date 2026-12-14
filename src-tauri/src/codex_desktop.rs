use serde::Serialize;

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

pub fn restart(force: bool) -> Result<RestartOutcome, String> {
    launch(close(force)?)
}

#[cfg(windows)]
pub fn close(force: bool) -> Result<Closed, String> {
    let initial = discover_processes()?;
    let app_id = initial
        .first()
        .map(|p| p.app_id.clone())
        .unwrap_or_else(|| format!("{}!App", crate::runtime::PACKAGE_FAMILY));
    if !initial.is_empty() {
        request_graceful_close(&initial);
        if !wait_for_exit(40)? {
            if !force {
                return Err(
                    "退出超时：Codex 仍在运行。请保存任务并正常退出，或确认强制关闭。".into(),
                );
            }
            let remaining = discover_processes()?;
            for process in remaining {
                if !initial.iter().any(|p| p.identity == process.identity) {
                    return Err("Codex 进程已变化，已停止强制关闭，请重新确认".into());
                }
                crate::child_process::stop_confirmed_desktop(&process.identity)?;
            }
            if !wait_for_exit(15)? {
                return Err("Codex 仍在运行，已取消切换".into());
            }
        }
    }
    ensure_stopped()?;
    Ok(Closed {
        app_id,
        count: initial.len(),
    })
}

#[cfg(windows)]
fn wait_for_exit(attempts: u32) -> Result<bool, String> {
    for _ in 0..attempts {
        if discover_processes()?.is_empty() {
            return Ok(true);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(false)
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
pub fn launch(closed: Closed) -> Result<RestartOutcome, String> {
    let explorer =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("无法定位 Windows 目录")?)
            .join("explorer.exe");
    let mut command = std::process::Command::new(explorer);
    command
        .arg(format!("shell:AppsFolder\\{}", closed.app_id))
        .creation_flags_no_window();
    command
        .spawn()
        .map_err(|error| format!("无法重新启动 Codex：{error}"))?;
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
#[derive(Debug)]
struct CodexProcess {
    pid: u32,
    identity: crate::child_process::Identity,
    app_id: String,
}

#[cfg(windows)]
fn discover_processes() -> Result<Vec<CodexProcess>, String> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err("无法枚举 Windows 进程".to_string());
    }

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
            && let Ok(identity) = crate::child_process::capture(entry.th32ProcessID)
            && std::path::Path::new(&identity.image)
                .parent()
                .and_then(|d| d.file_name())
                .is_some_and(|d| d.eq_ignore_ascii_case("app"))
            && application_user_model_id(entry.th32ProcessID).as_ref() == Some(&app_id)
        {
            result.push(CodexProcess {
                pid: entry.th32ProcessID,
                identity,
                app_id,
            });
        }
        has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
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
fn request_graceful_close(processes: &[CodexProcess]) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };
    use windows_sys::core::BOOL;

    unsafe extern "system" fn close_window(window: HWND, context: LPARAM) -> BOOL {
        let pids = unsafe { &*(context as *const Vec<u32>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        if pids.contains(&pid) {
            unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
        }
        1
    }

    let pids = processes
        .iter()
        .map(|process| process.pid)
        .collect::<Vec<_>>();
    unsafe { EnumWindows(Some(close_window), &pids as *const Vec<u32> as LPARAM) };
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
