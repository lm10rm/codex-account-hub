//! Job ownership is limited to our CLI children. Desktop termination requires explicit consent.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub pid: u32,
    created: u64,
    pub(crate) image: String,
}

impl Identity {
    pub(crate) fn started_ms(&self) -> Option<i64> {
        // FILETIME counts 100 ns intervals since 1601. The desktop DB uses Unix ms.
        let ticks = self.created.checked_sub(116_444_736_000_000_000)?;
        Some((ticks / 10_000) as i64)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub process: Identity,
    pub owner: Identity,
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::*;

    // Keep Win32 errors independent of the caller. Only a recorded CLI child can
    // be handled by recovery. A desktop process requires the user to quit Codex.
    #[derive(Clone, Copy, Debug)]
    enum ProcessError {
        Open(u32),
        Wait(u32),
        CreationTime(u32),
        Image(u32),
        Terminate(u32),
        ExitTimeout,
    }

    impl ProcessError {
        fn describe(self, kind: &str, pid: u32) -> String {
            let subject = format!("{kind} PID {pid}");
            let (message, code) = match self {
                Self::Open(code) => (format!("无法检查{subject}"), code),
                Self::Wait(code) => (format!("无法确认{subject} 的退出状态"), code),
                Self::CreationTime(code) => (format!("无法读取{subject} 的创建时间"), code),
                Self::Image(code) => (format!("无法核验{subject} 的程序路径"), code),
                Self::Terminate(code) => (format!("无法结束{subject}"), code),
                Self::ExitTimeout => return format!("{subject} 尚未退出"),
            };
            format!("{message}（Windows {code}）")
        }

        fn recovery(self, pid: u32) -> String {
            format!("{}，请重试恢复", self.describe("遗留子进程", pid))
        }

        fn desktop(self, pid: u32) -> String {
            format!(
                "{}，请手动退出 Codex 后重试",
                self.describe("Codex 桌面进程", pid)
            )
        }
    }

    // Store the value rather than a raw pointer so the owning handle may cross async awaits.
    pub struct Handle(isize);
    impl Handle {
        fn raw(&self) -> HANDLE {
            self.0 as HANDLE
        }
        fn open(pid: u32, access: u32) -> Result<Option<Self>, ProcessError> {
            let raw = unsafe { OpenProcess(access, 0, pid) };
            if raw.is_null() {
                let error = unsafe { GetLastError() };
                if error == ERROR_INVALID_PARAMETER {
                    return Ok(None);
                }
                return Err(ProcessError::Open(error));
            }
            Ok(Some(Self(raw as isize)))
        }
        fn running(&self, wait_ms: u32) -> Result<bool, ProcessError> {
            match unsafe { WaitForSingleObject(self.raw(), wait_ms) } {
                WAIT_OBJECT_0 => Ok(false),
                WAIT_TIMEOUT => Ok(true),
                _ => Err(ProcessError::Wait(unsafe { GetLastError() })),
            }
        }
        fn identity(&self, pid: u32) -> Result<Identity, ProcessError> {
            let mut created = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if unsafe {
                GetProcessTimes(self.raw(), &mut created, &mut exit, &mut kernel, &mut user)
            } == 0
            {
                return Err(ProcessError::CreationTime(unsafe { GetLastError() }));
            }
            let mut image = vec![0u16; 32768];
            let mut length = image.len() as u32;
            if unsafe {
                QueryFullProcessImageNameW(
                    self.raw(),
                    PROCESS_NAME_WIN32,
                    image.as_mut_ptr(),
                    &mut length,
                )
            } == 0
            {
                return Err(ProcessError::Image(unsafe { GetLastError() }));
            }
            Ok(Identity {
                pid,
                created: (u64::from(created.dwHighDateTime) << 32)
                    | u64::from(created.dwLowDateTime),
                image: String::from_utf16_lossy(&image[..length as usize]),
            })
        }

        fn live_identity(&self, pid: u32) -> Result<Option<Identity>, ProcessError> {
            if !self.running(0)? {
                return Ok(None);
            }
            let identity = self.identity(pid);
            // The executable path may become unavailable during shutdown. Only
            // discard an error when the same process handle confirms its exit.
            if !self.running(0)? {
                return Ok(None);
            }
            identity.map(Some)
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.raw()) };
        }
    }

    pub fn capture(pid: u32) -> Result<Identity, String> {
        Handle::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .map_err(|e| e.describe("子进程", pid))?
            .ok_or("子进程已退出")?
            .identity(pid)
            .map_err(|e| e.describe("子进程", pid))
    }

    const INSPECT: u32 = PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZATION_SYNCHRONIZE;

    fn inspect(pid: u32) -> Result<Option<Identity>, ProcessError> {
        match Handle::open(pid, INSPECT)? {
            Some(handle) => handle.live_identity(pid),
            None => Ok(None),
        }
    }

    #[derive(Default)]
    pub(crate) struct DesktopProbe {
        waits: u32,
    }

    impl DesktopProbe {
        const WAIT_MS: u32 = 100;
        const MAX_WAITS: u32 = 2_000 / Self::WAIT_MS;

        // Share the wait budget across helpers. A Toolhelp snapshot taken before
        // a wait may miss a newly started instance, so refresh it before use.
        pub(crate) fn scan<T>(
            &mut self,
            mut snapshot: impl FnMut(&mut Self) -> Result<T, String>,
        ) -> Result<T, String> {
            loop {
                let before = self.waits;
                let result = snapshot(self)?;
                if self.waits == before {
                    return Ok(result);
                }
            }
        }

        fn read_identity(
            &mut self,
            mut read: impl FnMut() -> Result<Option<Identity>, ProcessError>,
            mut running: impl FnMut(u32) -> Result<bool, ProcessError>,
        ) -> Result<Option<Identity>, ProcessError> {
            // During teardown the image may disappear before the process handle
            // signals. Wait on that exact handle, never infer exit from error 5.
            loop {
                match read() {
                    Err(ProcessError::Image(ERROR_ACCESS_DENIED))
                        if self.waits < Self::MAX_WAITS =>
                    {
                        self.waits += 1;
                        if !running(Self::WAIT_MS)? {
                            return Ok(None);
                        }
                    }
                    result => return result,
                }
            }
        }

        fn inspect(&mut self, pid: u32) -> Result<Option<Identity>, ProcessError> {
            let Some(handle) = Handle::open(pid, INSPECT)? else {
                return Ok(None);
            };
            self.read_identity(|| handle.live_identity(pid), |ms| handle.running(ms))
        }

        fn recheck(&mut self, pid: u32) -> Result<Option<Identity>, ProcessError> {
            // Re-open once without requesting termination rights.
            self.waits += 1;
            std::thread::sleep(std::time::Duration::from_millis(Self::WAIT_MS.into()));
            self.inspect(pid)
        }

        pub(crate) fn capture(&mut self, pid: u32) -> Result<Option<Identity>, String> {
            self.inspect(pid)
                .or_else(|error| match error {
                    ProcessError::Image(ERROR_ACCESS_DENIED) | ProcessError::Wait(_) => Err(error),
                    _ if self.waits < Self::MAX_WAITS => self.recheck(pid),
                    _ => Err(error),
                })
                .map_err(|e| e.desktop(pid))
        }
    }

    pub fn desktop_running(identity: &Identity) -> Result<bool, String> {
        Ok(DesktopProbe::default().capture(identity.pid)?.as_ref() == Some(identity))
    }

    pub fn running(identity: &Identity) -> Result<bool, String> {
        Ok(inspect(identity.pid)
            .map_err(|e| e.recovery(identity.pid))?
            .as_ref()
            == Some(identity))
    }

    pub fn legacy_running(pid: u32) -> Result<bool, String> {
        match Handle::open(pid, SYNCHRONIZATION_SYNCHRONIZE).map_err(|e| e.recovery(pid))? {
            Some(handle) => handle.running(0).map_err(|e| e.recovery(pid)),
            None => Ok(false),
        }
    }

    pub fn stop(record: &Record) -> Result<(), String> {
        if record.version != 1 {
            return Err("子进程记录版本不受支持".into());
        }
        if !running(&record.process)? {
            return Ok(());
        }
        if record.process.pid == std::process::id() {
            return Err("恢复记录指向管理器自身，已拒绝结束进程".into());
        }
        let current_owner = capture(std::process::id())?;
        if record.owner != current_owner && running(&record.owner)? {
            return Err("子进程仍由另一正在运行的管理器使用，请退出另一实例后重试恢复".into());
        }
        stop_verified(&record.process).map_err(|e| e.recovery(record.process.pid))
    }

    pub fn stop_confirmed_desktop(identity: &Identity) -> Result<(), String> {
        stop_verified(identity).or_else(|error| {
            resolve_desktop_failure(
                identity,
                error,
                DesktopProbe::default().recheck(identity.pid),
            )
        })
    }

    fn resolve_desktop_failure(
        identity: &Identity,
        error: ProcessError,
        recheck: Result<Option<Identity>, ProcessError>,
    ) -> Result<(), String> {
        // An intervening exit or PID reuse is harmless. An inaccessible or
        // still-matching process must block the switch with the original error.
        match recheck {
            Ok(now) if now.as_ref() != Some(identity) => Ok(()),
            _ => Err(error.desktop(identity.pid)),
        }
    }

    fn stop_verified(identity: &Identity) -> Result<(), ProcessError> {
        let Some(handle) = Handle::open(identity.pid, INSPECT | PROCESS_TERMINATE)? else {
            return Ok(());
        };
        // Check through the same handle used to terminate, avoiding PID reuse between checks.
        if handle.live_identity(identity.pid)?.as_ref() != Some(identity) {
            return Ok(());
        }
        if unsafe { TerminateProcess(handle.raw(), 1) } == 0 {
            let error = ProcessError::Terminate(unsafe { GetLastError() });
            if handle.running(200)? {
                return Err(error);
            }
            return Ok(());
        }
        if handle.running(3000)? {
            return Err(ProcessError::ExitTimeout);
        }
        Ok(())
    }

    /// The OS closes this non-inheritable handle even when the hub crashes or exits abruptly.
    pub struct ChildJob {
        _handle: Handle,
    }
    impl ChildJob {
        pub fn attach(pid: u32) -> Result<Self, String> {
            let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if raw.is_null() {
                return Err("无法创建子进程回收任务".into());
            }
            let handle = Handle(raw as isize);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            // Own the direct CLI only: a browser opened by `codex login` must outlive it.
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            if unsafe {
                SetInformationJobObject(
                    handle.raw(),
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            } == 0
            {
                return Err("无法设置子进程退出回收策略".into());
            }
            let process = Handle::open(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE)
                .map_err(|e| e.describe("子进程", pid))?
                .ok_or("子进程已退出")?;
            if unsafe { AssignProcessToJobObject(handle.raw(), process.raw()) } == 0 {
                return Err(format!(
                    "无法托管子进程（Windows {}），已取消本次操作",
                    unsafe { GetLastError() }
                ));
            }
            Ok(Self { _handle: handle })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn image_denied_until_exit_refreshes_the_snapshot_before_reporting_no_processes() {
            let mut snapshots = 0;
            let mut waited = 0;
            let pids = DesktopProbe::default()
                .scan(|probe| {
                    snapshots += 1;
                    if snapshots == 1 {
                        let process = probe
                            .read_identity(
                                || Err(ProcessError::Image(ERROR_ACCESS_DENIED)),
                                |ms| {
                                    waited += ms;
                                    Ok(waited < 600)
                                },
                            )
                            .unwrap();
                        assert!(process.is_none());
                        Ok(vec![])
                    } else {
                        // A new instance started while the old helper was exiting.
                        Ok(vec![456])
                    }
                })
                .unwrap();
            assert_eq!(waited, 600);
            assert_eq!(snapshots, 2);
            assert_eq!(pids, [456]);
        }

        #[test]
        fn readable_again_at_the_deadline_keeps_the_live_identity() {
            let expected = Identity {
                pid: 123,
                created: 1,
                image: "fixture.exe".into(),
            };
            let mut attempts = 0;
            let identity = DesktopProbe::default()
                .read_identity(
                    || {
                        attempts += 1;
                        if attempts <= DesktopProbe::MAX_WAITS {
                            Err(ProcessError::Image(ERROR_ACCESS_DENIED))
                        } else {
                            Ok(Some(expected.clone()))
                        }
                    },
                    |_| Ok(true),
                )
                .unwrap();
            assert_eq!(identity, Some(expected));
        }

        #[test]
        fn persistent_denial_blocks_the_scan_with_one_shared_wait_budget() {
            let mut waited = 0;
            let error = DesktopProbe::default()
                .scan(|probe| {
                    for pid in [123, 456] {
                        probe
                            .read_identity(
                                || Err(ProcessError::Image(ERROR_ACCESS_DENIED)),
                                |ms| {
                                    waited += ms;
                                    Ok(pid == 456)
                                },
                            )
                            .map_err(|error| error.desktop(pid))?;
                    }
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(waited, 2_000);
            assert!(error.contains("PID 456") && error.contains("Windows 5"));
        }

        #[test]
        fn failed_wait_and_other_errors_are_not_proof_of_exit() {
            let mut probe = DesktopProbe::default();
            let failure = probe.read_identity(
                || Err(ProcessError::Image(ERROR_ACCESS_DENIED)),
                |_| Err(ProcessError::Wait(6)),
            );
            assert!(matches!(failure, Err(ProcessError::Wait(6))));
            for error in [
                ProcessError::Image(6),
                ProcessError::CreationTime(ERROR_ACCESS_DENIED),
            ] {
                assert!(probe.read_identity(|| Err(error), |_| panic!()).is_err());
            }
        }

        #[test]
        fn desktop_errors_do_not_suggest_child_recovery() {
            for error in [
                ProcessError::Open(5),
                ProcessError::Wait(6),
                ProcessError::CreationTime(5),
                ProcessError::Image(5),
                ProcessError::Terminate(5),
                ProcessError::ExitTimeout,
            ] {
                let message = error.desktop(123);
                assert!(message.contains("Codex 桌面进程 PID 123"));
                assert!(message.contains("手动退出"));
                assert!(!message.contains("子进程") && !message.contains("恢复"));
                assert!(error.recovery(123).contains("重试恢复"));
            }
        }

        #[test]
        fn failed_termination_requires_positive_evidence_of_exit_or_pid_reuse() {
            let expected = Identity {
                pid: 123,
                created: 1,
                image: "fixture.exe".into(),
            };
            let resolve = |observation| {
                resolve_desktop_failure(&expected, ProcessError::Terminate(5), observation)
            };
            assert!(resolve(Ok(None)).is_ok());
            let mut reused = expected.clone();
            reused.created += 1;
            assert!(resolve(Ok(Some(reused))).is_ok());
            for observation in [Ok(Some(expected.clone())), Err(ProcessError::Open(6))] {
                let error = resolve(observation).unwrap_err();
                assert!(error.contains("Windows 5"));
                assert!(error.contains("无法结束"));
            }
        }
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub fn sleeper() -> tokio::process::Child {
        tokio::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .creation_flags(0x08000000)
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    #[test]
    fn desktop_stop_skips_reused_pids_and_already_exited_processes() {
        tauri::async_runtime::block_on(async {
            let mut child = sleeper();
            let identity = DesktopProbe::default()
                .capture(child.id().unwrap())
                .unwrap()
                .unwrap();
            assert!(desktop_running(&identity).unwrap());

            let mut wrong_time = identity.clone();
            wrong_time.created += 1;
            let mut wrong_path = identity.clone();
            wrong_path.image.push_str(".different");
            for stale in [wrong_time, wrong_path] {
                assert!(!desktop_running(&stale).unwrap());
                stop_confirmed_desktop(&stale).unwrap();
                assert!(child.try_wait().unwrap().is_none());
            }

            stop_confirmed_desktop(&identity).unwrap();
            assert!(child.try_wait().unwrap().is_some());
            assert!(!desktop_running(&identity).unwrap());
            stop_confirmed_desktop(&identity).unwrap();
        });
    }

    #[test]
    fn verified_recovery_rejects_reused_pid_and_live_other_owner() {
        tauri::async_runtime::block_on(async {
            let mut child = sleeper();
            let mut other_owner = sleeper();
            let mut record = Record {
                version: 1,
                process: capture(child.id().unwrap()).unwrap(),
                owner: capture(std::process::id()).unwrap(),
            };
            record.process.created += 1;
            stop(&record).unwrap();
            assert!(child.try_wait().unwrap().is_none());
            record.process = capture(child.id().unwrap()).unwrap();
            record.process.image.push_str(".different");
            stop(&record).unwrap();
            assert!(child.try_wait().unwrap().is_none());
            record.process = capture(child.id().unwrap()).unwrap();
            record.owner = capture(other_owner.id().unwrap()).unwrap();
            assert!(stop(&record).is_err());
            assert!(child.try_wait().unwrap().is_none());
            other_owner.kill().await.unwrap();
            stop(&record).unwrap();
            assert!(child.try_wait().unwrap().is_some());
        });
    }

    #[test]
    fn job_owner_helper() {
        let Some(path) = std::env::var_os("HUB_JOB_TEST_READY") else {
            return;
        };
        tauri::async_runtime::block_on(async {
            let mut child = sleeper();
            let _job = ChildJob::attach(child.id().unwrap()).unwrap();
            std::fs::write(path, child.id().unwrap().to_string()).unwrap();
            let _ = child.wait().await;
        });
    }

    #[test]
    fn abrupt_owner_exit_reaps_job_child_without_touching_unrelated_process() {
        tauri::async_runtime::block_on(async {
            let root = std::env::temp_dir().join(format!(
                "codex-hub-job-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let ready = root.join("ready.txt");
            let mut unrelated = sleeper();
            let mut owner = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "child_process::tests::job_owner_helper",
                    "--nocapture",
                ])
                .env("HUB_JOB_TEST_READY", &ready)
                .creation_flags(0x08000000)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            for _ in 0..100 {
                if ready.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let pid: u32 = std::fs::read_to_string(&ready)
                .expect("fixture helper did not start")
                .parse()
                .unwrap();
            assert!(legacy_running(pid).unwrap());
            owner.kill().await.unwrap();
            for _ in 0..60 {
                if !legacy_running(pid).unwrap() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(!legacy_running(pid).unwrap());
            assert!(unrelated.try_wait().unwrap().is_none());
            unrelated.kill().await.unwrap();
            assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
            std::fs::remove_dir_all(root).unwrap();
        });
    }
}
