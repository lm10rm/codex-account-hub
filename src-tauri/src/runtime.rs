use semver::Version;
use serde::Serialize;
use serde_json::Value;
use std::{
    env, fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

pub const PACKAGE_FAMILY: &str = "OpenAI.Codex_2p2nqsd0c76g0";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub codex_path: String,
    pub codex_home: String,
    pub codex_version: String,
    pub source: &'static str,
    pub can_login: bool,
}

pub fn codex_home() -> Result<String, String> {
    let home = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|v| PathBuf::from(v).join(".codex")))
        .ok_or("无法确定 Codex Home")?;
    crate::recovery::checked_path(&home)?;
    home.into_os_string()
        .into_string()
        .map_err(|_| "Codex Home 路径无效".into())
}

struct Cached {
    runtime: RuntimeInfo,
    checked: Instant,
    modified: SystemTime,
}
static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

pub fn desktop_available() -> bool {
    package_roots()
        .iter()
        .any(|root| root.join("app/resources/codex.exe").is_file())
}

pub fn redetect() -> Result<RuntimeInfo, String> {
    *CACHE.lock().map_err(|_| "运行时缓存不可用")? = None;
    discover_runtime()
}

pub fn discover_runtime() -> Result<RuntimeInfo, String> {
    let home = codex_home()?;
    let mut cache = CACHE.lock().map_err(|_| "Codex 运行时缓存不可用")?;
    if let Some(entry) = &*cache
        && entry.runtime.codex_home == home
        && entry.checked.elapsed() < Duration::from_secs(120)
        && fs::metadata(&entry.runtime.codex_path)
            .and_then(|m| m.modified())
            .ok()
            == Some(entry.modified)
    {
        return Ok(entry.runtime.clone());
    }
    let mut candidates = Vec::new();
    for root in package_roots() {
        candidates.push((root.join("app/resources/codex.exe"), "桌面安装包"));
    }
    let mut best = None;
    // Never let a wrapper or the current working directory win executable discovery.
    if let Some(path) = env::var_os("PATH") {
        let cwd = env::current_dir().ok();
        for dir in env::split_paths(&path) {
            if !dir.is_absolute() || Some(&dir) == cwd.as_ref() {
                continue;
            }
            candidates.push((dir.join("codex.exe"), "PATH"));
            candidates.push((dir.join("node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/codex/codex.exe"),"npm"));
        }
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        candidates.push((
            PathBuf::from(profile).join(".local/bin/codex.exe"),
            "用户安装",
        ));
    }
    if let Some(app_data) = env::var_os("LOCALAPPDATA") {
        let root = PathBuf::from(app_data).join("OpenAI/Codex/bin");
        candidates.push((root.join("codex.exe"), "本地备用"));
        if let Ok(entries) = fs::read_dir(root) {
            candidates.extend(
                entries
                    .flatten()
                    .map(|e| (e.path().join("codex.exe"), "本地备用")),
            );
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut found = false;
    for (path, source) in candidates {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !path.is_absolute() || !meta.is_file() || meta.len() == 0 || !seen.insert(path.clone()) {
            continue;
        }
        found = true;
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Some(version) = probe(&path) else {
            continue;
        };
        let desktop = source == "桌面安装包";
        if best.as_ref().is_none_or(|(v, _, _, _)| &version > v) {
            best = Some((version, path, source, modified));
        }
        if desktop {
            break;
        }
    }
    let (version, path, source, modified) = best.ok_or(if found {
        "Codex 版本不兼容或能力检测超时，请更新官方 CLI 或桌面端"
    } else {
        "未找到 codex.exe，请确认已安装 Codex 桌面端或原生 CLI"
    })?;
    // Generating the protocol schema writes hundreds of small temporary files.
    // Keep a positive result across routine rediscovery of the same binary.
    let can_login = cache.as_ref().is_some_and(|entry| {
        entry.runtime.can_login
            && Path::new(&entry.runtime.codex_path) == path
            && entry.modified == modified
            && entry.runtime.codex_version == format!("codex-cli {version}")
    }) || probe_login(&path).unwrap_or(false);
    let runtime = RuntimeInfo {
        codex_path: path.to_str().ok_or("Codex 路径无效")?.to_owned(),
        codex_home: home,
        codex_version: format!("codex-cli {version}"),
        source,
        can_login,
    };
    *cache = Some(Cached {
        runtime: runtime.clone(),
        checked: Instant::now(),
        modified,
    });
    Ok(runtime)
}

fn version_from(text: &str) -> Option<Version> {
    let v = Version::parse(text.trim().strip_prefix("codex-cli ")?).ok()?;
    (v >= Version::new(0, 153, 4)).then_some(v)
}

fn probe(path: &Path) -> Option<Version> {
    let version = version_from(&output(path, &["--version"])?)?;
    let help = output(path, &["app-server", "--help"])?;
    (help.contains("--stdio") && help.contains("app-server")).then_some(version)
}

// Check the installed App Server offline. Starting an actual login to test
// support would allocate an OAuth listener and interfere with a user's login.
fn probe_login(path: &Path) -> Option<bool> {
    let dir = tempfile::tempdir().ok()?;
    output(
        path,
        &[
            "app-server",
            "generate-json-schema",
            "--out",
            dir.path().to_str()?,
        ],
    )?;
    let read = |file: &str| -> Option<Value> {
        let source = fs::File::open(dir.path().join(file)).ok()?;
        serde_json::from_reader(std::io::BufReader::new(source.take(4 * 1024 * 1024))).ok()
    };
    Some(login_protocol_supported(
        &read("ClientRequest.json")?,
        &read("ServerNotification.json")?,
        &read("v2/LoginAccountResponse.json")?,
    ))
}

fn login_protocol_supported(request: &Value, notification: &Value, response: &Value) -> bool {
    fn variant<'a>(schema: &'a Value, key: &str, name: &str) -> Option<&'a Value> {
        schema["oneOf"].as_array()?.iter().find(|v| {
            let field = &v["properties"][key];
            field["const"] == name || field["enum"][0] == name
        })
    }
    let params = &request["definitions"]["LoginAccountParams"];
    let completed = &notification["definitions"]["AccountLoginCompletedNotification"]["properties"];
    variant(request, "method", "account/login/start").is_some()
        && variant(request, "method", "account/login/cancel").is_some()
        && request["definitions"]["CancelLoginAccountParams"]["properties"]["loginId"].is_object()
        && variant(notification, "method", "account/login/completed").is_some()
        && completed["loginId"].is_object()
        && completed["success"].is_object()
        && variant(params, "type", "chatgpt").is_some()
        && variant(response, "type", "chatgpt").is_some_and(|v| {
            v["properties"]["authUrl"].is_object() && v["properties"]["loginId"].is_object()
        })
}

fn output(path: &Path, args: &[&str]) -> Option<String> {
    let dir = tempfile::tempdir().ok()?;
    let mut out = tempfile::tempfile_in(dir.path()).ok()?;
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .args(args)
        .env("CODEX_HOME", dir.path())
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(out.try_clone().ok()?)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    out.rewind().ok()?;
    let mut text = String::new();
    out.take(128 * 1024).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(windows)]
fn package_roots() -> Vec<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily},
    };
    let family: Vec<u16> = PACKAGE_FAMILY.encode_utf16().chain(Some(0)).collect();
    let (mut count, mut length) = (0, 0);
    let result = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            null_mut(),
            &mut length,
            null_mut(),
        )
    };
    if result != ERROR_INSUFFICIENT_BUFFER || count == 0 {
        return vec![];
    }
    let mut buffer = vec![0u16; length as usize];
    let mut names = vec![null_mut(); count as usize];
    if unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            names.as_mut_ptr(),
            &mut length,
            buffer.as_mut_ptr(),
        )
    } != 0
    {
        return vec![];
    }
    let mut roots = Vec::new();
    for name in names.into_iter().take(count as usize) {
        let mut len = 0;
        if unsafe { GetPackagePathByFullName(name, &mut len, null_mut()) }
            != ERROR_INSUFFICIENT_BUFFER
        {
            continue;
        }
        let mut path = vec![0u16; len as usize];
        if unsafe { GetPackagePathByFullName(name, &mut len, path.as_mut_ptr()) } == 0 && len > 1 {
            roots.push(PathBuf::from(OsString::from_wide(
                &path[..len as usize - 1],
            )));
        }
    }
    roots
}
#[cfg(not(windows))]
fn package_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn login_requires_complete_browser_flow_not_just_api_or_device_code() {
        let request = json!({
            "oneOf":[
                {"properties":{"method":{"enum":["account/login/start"]}}},
                {"properties":{"method":{"const":"account/login/cancel"}}}
            ],
            "definitions":{
                "LoginAccountParams":{"oneOf":[{"properties":{"type":{"enum":["chatgpt"]}}}]},
                "CancelLoginAccountParams":{"properties":{"loginId":{}}}
            }
        });
        let notification = json!({
            "oneOf":[{"properties":{"method":{"enum":["account/login/completed"]}}}],
            "definitions":{"AccountLoginCompletedNotification":{"properties":{"success":{},"loginId":{}}}}
        });
        let response = json!({
            "oneOf":[{"properties":{"type":{"enum":["chatgpt"]},"authUrl":{},"loginId":{}}}]
        });
        assert!(login_protocol_supported(&request, &notification, &response));
        let mut missing = request.clone();
        missing["oneOf"][1] = Value::Null;
        assert!(!login_protocol_supported(
            &missing,
            &notification,
            &response
        ));
        assert!(!login_protocol_supported(&request, &Value::Null, &response));
        let mut missing = response.clone();
        missing["oneOf"][0]["properties"]["authUrl"] = Value::Null;
        assert!(!login_protocol_supported(&request, &notification, &missing));
        missing = response;
        missing["oneOf"][0]["properties"]["type"]["enum"][0] = json!("chatgptDeviceCode");
        assert!(!login_protocol_supported(&request, &notification, &missing));
    }

    #[test]
    fn accepts_supported_releases_and_rejects_invalid_cli_output() {
        for version in ["0.153.4", "0.167.0-alpha.4.1", "0.177.4"] {
            assert!(version_from(&format!("codex-cli {version}\r\n")).is_some());
        }
        for output in [
            "codex-cli 0.153.3",
            "codex-cli 1",
            "other 0.177.4",
            "codex-cli 0.177.4\nerror",
        ] {
            assert!(version_from(output).is_none());
        }
    }
    #[test]
    #[ignore = "probes installed CLI version, help and protocol schema using empty temp directories"]
    fn installed_cli_capabilities() {
        let runtime = discover_runtime().unwrap();
        eprintln!("{} / {}", runtime.source, runtime.codex_version);
        assert!(runtime.can_login);
    }
}
