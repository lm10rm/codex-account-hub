use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GlobalFree, HWND},
    System::{DataExchange::*, Memory::*, Registry::*},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};
use windows_sys::w;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub(super) fn open_default(url: &str) -> Result<(), String> {
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            w!("open"),
            wide(url).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err("无法打开默认浏览器，请尝试手动复制登录链接".into());
    }
    Ok(())
}

fn clipboard_data(format: u32, data: &[u16]) -> bool {
    unsafe {
        let buffer = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(data));
        if buffer.is_null() {
            return false;
        }
        let destination = GlobalLock(buffer).cast::<u16>();
        if !destination.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), destination, data.len());
            GlobalUnlock(buffer);
            if !SetClipboardData(format, buffer).is_null() {
                // The system owns this allocation from here on.
                return true;
            }
        }
        GlobalFree(buffer);
        false
    }
}

pub fn copy(url: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    const FAILED: &str = "无法复制登录链接，请稍后重试";
    super::validate_url(url)?;
    let value = wide(url);
    unsafe {
        // EmptyClipboard needs a non-null owner. Keep the clipboard local to
        // this device by excluding this sensitive item from Windows history.
        let private = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        if private == 0 {
            return Err(FAILED.into());
        }
        let owner = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if owner.is_null() {
            return Err(FAILED.into());
        }
        let opened = OpenClipboard(owner) != 0;
        let ok = opened
            && EmptyClipboard() != 0
            && clipboard_data(private, &[0, 0])
            && clipboard_data(CF_UNICODETEXT, &value);
        if opened {
            CloseClipboard();
        }
        DestroyWindow(owner);
        if ok { Ok(()) } else { Err(FAILED.into()) }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(super) enum Browser {
    Chrome,
    Edge,
}

impl Browser {
    fn app_path(self) -> &'static str {
        match self {
            Self::Chrome => r"Google\Chrome\Application\chrome.exe",
            Self::Edge => r"Microsoft\Edge\Application\msedge.exe",
        }
    }

    fn installed(self) -> Option<PathBuf> {
        [
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "LOCALAPPDATA",
        ]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|root| PathBuf::from(root).join(self.app_path()))
        .find(|path| path.is_absolute() && path.is_file())
    }

    fn check_policy(self) -> Result<(), String> {
        let key = match self {
            Self::Chrome => r"SOFTWARE\Policies\Google\Chrome",
            Self::Edge => r"SOFTWARE\Policies\Microsoft\Edge",
        };
        for path in [wide(key), wide(&format!(r"{key}\Recommended"))] {
            for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
                for view in [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY] {
                    let status = unsafe {
                        RegGetValueW(
                            hive,
                            path.as_ptr(),
                            w!("UserDataDir"),
                            RRF_RT_ANY | view,
                            null_mut(),
                            null_mut(),
                            null_mut(),
                        )
                    };
                    check_policy_result(status)?;
                }
            }
        }
        Ok(())
    }
}

fn check_policy_result(status: u32) -> Result<(), String> {
    match status {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        0 => Err(
            "浏览器策略已指定用户数据目录，无法保证隔离。请改用另一款浏览器或复制登录链接".into(),
        ),
        _ => Err("无法检查浏览器的用户数据目录策略，已停止启动。请尝试复制登录链接".into()),
    }
}

fn preferred() -> Browser {
    let mut value = [0u16; 256];
    let mut len = std::mem::size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"SOFTWARE\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice"),
            w!("ProgId"),
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if status == 0 && String::from_utf16_lossy(&value).starts_with("MSEdgeHTM") {
        Browser::Edge
    } else {
        Browser::Chrome
    }
}

pub(super) fn resolve(browser: &str) -> Result<PathBuf, String> {
    use Browser::*;
    let choices: &[Browser] = match browser {
        "chrome" => &[Chrome],
        "edge" => &[Edge],
        "auto" if preferred() == Edge => &[Edge, Chrome],
        "auto" => &[Chrome, Edge],
        _ => return Err("不支持该登录浏览器".into()),
    };
    for choice in choices {
        if let Some(exe) = choice.installed() {
            choice.check_policy()?;
            return Ok(exe);
        }
    }
    Err("未检测到所选浏览器，请安装 Chrome 或 Edge，或复制登录链接".into())
}

pub(super) fn command(exe: &Path, profile: &Path, url: &str) -> Command {
    let mut data_arg = std::ffi::OsString::from("--user-data-dir=");
    data_arg.push(profile);
    let mut command = Command::new(exe);
    command
        .arg(data_arg)
        .args([
            "--new-window",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-mode",
            "--disable-extensions",
            "--disable-sync",
        ])
        .arg(url)
        .env_remove("CODEX_HOME")
        .env_remove("OPENAI_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

// The caller keeps the original Child handle alive throughout enumeration.
// Never enumerate by executable name or send a close using a PID from disk.
pub(super) fn close(child: &std::process::Child) -> bool {
    struct Request {
        pid: u32,
        sent: bool,
    }
    unsafe extern "system" fn visit(hwnd: HWND, request: isize) -> i32 {
        let mut pid = 0;
        unsafe {
            // EnumWindows is synchronous and the request lives on our stack.
            let request = &mut *(request as *mut Request);
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == request.pid && IsWindowVisible(hwnd) != 0 {
                request.sent |= PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0;
            }
        }
        1
    }
    let mut request = Request {
        pid: child.id(),
        sent: false,
    };
    unsafe {
        EnumWindows(Some(visit), std::ptr::from_mut(&mut request) as isize);
    }
    request.sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_presence_and_unreadable_policy_both_block_launch() {
        assert!(check_policy_result(0).is_err());
        assert!(check_policy_result(5).is_err());
        assert!(check_policy_result(ERROR_FILE_NOT_FOUND).is_ok());
        assert!(check_policy_result(ERROR_PATH_NOT_FOUND).is_ok());
    }

    #[test]
    fn browser_receives_exactly_one_new_data_directory_and_one_literal_url() {
        let url = "https://auth.openai.com/oauth/authorize?state=x&challenge=%20";
        let command = command(
            Path::new("browser.exe"),
            Path::new(r"C:\登录 1\profile"),
            url,
        );
        let args = command
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(args[0], r"--user-data-dir=C:\登录 1\profile");
        assert_eq!(
            args.iter()
                .filter(|arg| arg.starts_with("--user-data-dir"))
                .count(),
            1
        );
        assert_eq!(
            args.iter()
                .filter(|arg| !arg.starts_with("--"))
                .copied()
                .collect::<Vec<_>>(),
            [url]
        );
    }
}
