use super::windows;
use crate::{child_process, recovery::checked_path};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Duration;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

const ROOT: &str = "login-browsers";
const PREFIX: &str = "login-";
const RANDOM_LENGTH: usize = 20;
const MARKER: &str = "hub-login-browser.json";
const PROFILE: &str = "profile";
const CREATE_FAILED: &str = "无法创建独立浏览器配置，请尝试复制登录链接";
const RECORD_FAILED: &str = "无法记录独立浏览器的运行状态，请关闭该登录窗口";
const CLEAN_FAILED: &str = "部分临时浏览器配置未能清理，请关闭独立登录窗口后重试";

#[derive(Serialize, Deserialize)]
struct Marker {
    version: u32,
    directory: String,
    process: child_process::Identity,
}

fn create(data_dir: &Path) -> Result<tempfile::TempDir, String> {
    let root = data_dir.join(ROOT);
    checked_path(&root)?;
    fs::create_dir_all(&root).map_err(|_| CREATE_FAILED)?;
    checked_path(&root)?;
    let temp = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(RANDOM_LENGTH)
        .tempdir_in(root)
        .map_err(|_| CREATE_FAILED)?;
    let profile = temp.path().join(PROFILE);
    fs::create_dir(&profile).map_err(|_| CREATE_FAILED)?;
    checked_path(&profile)?;
    Ok(temp)
}

fn record(dir: &Path, process: child_process::Identity) -> Result<(), String> {
    let marker = Marker {
        version: 1,
        directory: dir
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(RECORD_FAILED)?
            .into(),
        process,
    };
    let bytes = serde_json::to_vec(&marker).map_err(|_| RECORD_FAILED)?;
    crate::vault::atomic_write(&dir.join(MARKER), &bytes)
}

pub(super) struct Window {
    pub(super) request_id: String,
    directory: PathBuf,
    child: Child,
}

impl Window {
    pub(super) fn open(
        data_dir: &Path,
        id: &str,
        url: &str,
        browser: &str,
    ) -> Result<Self, String> {
        let exe = windows::resolve(browser)?;
        let temp = create(data_dir)?;
        let child = windows::command(&exe, &temp.path().join(PROFILE), url)
            .spawn()
            .map_err(|_| "无法启动独立登录浏览器，请尝试复制登录链接")?;
        let window = Self {
            request_id: id.to_owned(),
            directory: temp.keep(),
            child,
        };
        if child_process::capture(window.child.id())
            .and_then(|identity| record(&window.directory, identity))
            .is_err()
        {
            window.finish(true);
            return Err(RECORD_FAILED.into());
        }
        Ok(window)
    }

    pub(super) fn exited(&mut self) -> Result<bool, String> {
        self.child
            .try_wait()
            .map(|s| s.is_some())
            .map_err(|_| "无法确认登录窗口状态".into())
    }

    pub(super) fn finish(mut self, auto_close: bool) {
        // With auto-close disabled we still clean up after the user exits.
        // If the hub exits first, startup sweeps only profiles with a dead owner.
        let _ = std::thread::Builder::new()
            .name("login-browser-cleanup".into())
            .spawn(move || {
                if auto_close {
                    for _ in 0..30 {
                        if !matches!(self.exited(), Ok(false)) {
                            break;
                        }
                        // A cancellation can arrive before Chromium creates a
                        // window. Never close a browser that ignored our profile.
                        let profile = self.directory.join(PROFILE);
                        if checked_path(&profile).is_ok()
                            && fs::read_dir(&profile)
                                .is_ok_and(|mut entries| entries.next().is_some())
                            && windows::close(&self.child)
                        {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(150));
                    }
                }
                if self.child.wait().is_ok() {
                    // The browser's utility processes can briefly hold files open.
                    for _ in 0..10 {
                        if remove(&self.directory).is_ok() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(300));
                    }
                }
            });
    }
}

fn check_tree(path: &Path) -> Result<(), String> {
    let mut pending = vec![path.to_owned()];
    while let Some(entry) = pending.pop() {
        let metadata = fs::symlink_metadata(&entry).map_err(|_| CLEAN_FAILED)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(CLEAN_FAILED.into());
        }
        if metadata.is_dir() {
            for child in fs::read_dir(entry).map_err(|_| CLEAN_FAILED)? {
                pending.push(child.map_err(|_| CLEAN_FAILED)?.path());
            }
        }
    }
    Ok(())
}

fn remove(dir: &Path) -> Result<(), String> {
    let marker = dir.join(MARKER);
    checked_path(&marker)?;
    let profile = dir.join(PROFILE);
    checked_path(&profile)?;
    if profile.try_exists().map_err(|_| CLEAN_FAILED)? {
        check_tree(&profile)?;
        fs::remove_dir_all(profile).map_err(|_| CLEAN_FAILED)?;
    }
    if marker.try_exists().map_err(|_| CLEAN_FAILED)? {
        fs::remove_file(marker).map_err(|_| CLEAN_FAILED)?;
    }
    // Never recursively delete siblings of the known profile.
    fs::remove_dir(dir).map_err(|_| CLEAN_FAILED.into())
}

fn cleanup_one(dir: &Path) -> Result<bool, String> {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return Ok(false);
    };
    if !name.strip_prefix(PREFIX).is_some_and(|suffix| {
        suffix.len() == RANDOM_LENGTH && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    }) {
        return Ok(false);
    }
    let path = dir.join(MARKER);
    checked_path(&path)?;
    if !path.try_exists().map_err(|_| CLEAN_FAILED)? {
        return Ok(false);
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .map_err(|_| CLEAN_FAILED)?;
    let metadata = file.metadata().map_err(|_| CLEAN_FAILED)?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(CLEAN_FAILED.into());
    }
    crate::auth_file::check_links(&file).map_err(|_| CLEAN_FAILED)?;
    let mut bytes = Vec::new();
    file.take(16_385)
        .read_to_end(&mut bytes)
        .map_err(|_| CLEAN_FAILED)?;
    if bytes.len() > 16_384 {
        return Err(CLEAN_FAILED.into());
    }
    let record: Marker = serde_json::from_slice(&bytes).map_err(|_| CLEAN_FAILED)?;
    if record.version != 1 || record.directory != name {
        return Err(CLEAN_FAILED.into());
    }
    if child_process::running(&record.process).map_err(|_| CLEAN_FAILED)? {
        return Ok(false);
    }
    remove(dir)?;
    Ok(true)
}

pub fn cleanup(data_dir: &Path) -> Result<usize, String> {
    let root = data_dir.join(ROOT);
    checked_path(&root)?;
    if !root.try_exists().map_err(|_| CLEAN_FAILED)? {
        return Ok(0);
    }
    let mut count = 0;
    let mut failed = false;
    for item in fs::read_dir(root).map_err(|_| CLEAN_FAILED)? {
        match item
            .map_err(|_| CLEAN_FAILED.to_owned())
            .and_then(|e| cleanup_one(&e.path()))
        {
            Ok(true) => count += 1,
            Ok(false) => {}
            Err(_) => failed = true,
        }
    }
    if failed {
        Err(CLEAN_FAILED.into())
    } else {
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_only_removes_owned_dead_profiles() {
        let data = tempfile::tempdir().unwrap();
        let live = create(data.path()).unwrap();
        let unmarked = create(data.path()).unwrap();
        let stale = create(data.path()).unwrap().keep();
        let owner = child_process::capture(std::process::id()).unwrap();
        record(live.path(), owner.clone()).unwrap();
        let mut reused = owner;
        reused.image.push_str(".different");
        record(&stale, reused).unwrap();
        fs::write(stale.join(PROFILE).join("Cookies"), b"example").unwrap();
        assert_ne!(live.path(), stale);
        assert_eq!(cleanup(data.path()).unwrap(), 1);
        assert!(!stale.exists());
        assert!(live.path().is_dir());
        assert!(unmarked.path().is_dir());
        assert_eq!(cleanup(data.path()).unwrap(), 0);
    }

    #[test]
    fn copied_marker_cannot_claim_another_profile() {
        let data = tempfile::tempdir().unwrap();
        let source = create(data.path()).unwrap();
        let target = create(data.path()).unwrap();
        let mut dead = child_process::capture(std::process::id()).unwrap();
        dead.image.push_str(".different");
        record(source.path(), dead).unwrap();
        fs::copy(source.path().join(MARKER), target.path().join(MARKER)).unwrap();
        assert!(cleanup_one(target.path()).is_err());
        assert!(target.path().join(PROFILE).is_dir());
    }

    #[test]
    fn recovery_refuses_a_linked_owner_file() {
        let data = tempfile::tempdir().unwrap();
        let temp = create(data.path()).unwrap();
        let mut dead = child_process::capture(std::process::id()).unwrap();
        dead.image.push_str(".different");
        record(temp.path(), dead).unwrap();
        fs::hard_link(temp.path().join(MARKER), data.path().join("outside")).unwrap();
        assert!(cleanup(data.path()).is_err());
        assert!(temp.path().join(PROFILE).is_dir());
    }

    #[test]
    fn only_matching_request_can_finish_and_clean_up_after_exit() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let data = tempfile::tempdir().unwrap();
        let directory = create(data.path()).unwrap().keep();
        // Spawn this test executable in list-only mode. No browser or network.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(child.wait().unwrap().success());
        let window = Window {
            request_id: "current".into(),
            directory: directory.clone(),
            child,
        };
        let browser = super::super::LoginBrowser(std::sync::Mutex::new(Some(window)));
        browser.finish("different", true);
        assert!(browser.0.lock().unwrap().is_some());
        browser.finish("current", false);
        assert!(browser.0.lock().unwrap().is_none());
        for _ in 0..100 {
            if !directory.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("finished profile was not cleaned up");
    }

    #[test]
    fn unrelated_siblings_are_preserved() {
        let data = tempfile::tempdir().unwrap();
        let temp = create(data.path()).unwrap();
        let unrelated = temp.path().join("not-a-browser");
        fs::write(&unrelated, b"example").unwrap();
        assert!(remove(temp.path()).is_err());
        assert_eq!(fs::read(unrelated).unwrap(), b"example");
    }
}
