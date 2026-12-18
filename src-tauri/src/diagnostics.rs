//! Persist only classified events and bindings to the exact failed authorization.
//! No provider messages, launch URLs, email addresses or credential contents cross IPC.
use crate::{UsageQueryError, recovery, vault};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::Manager;

const WEEK: u64 = 7 * 24 * 3600;
const LIMIT: usize = 500;

// Ignore whitespace and last_refresh rewrites. Only a change to the actual
// credentials should re-enable an authorization the server rejected.
fn credential_hash(auth: &[u8]) -> [u8; 32] {
    let tokens = serde_json::from_slice::<serde_json::Value>(auth)
        .ok()
        .and_then(|v| serde_json::to_vec(v.get("tokens")?).ok());
    Sha256::digest(tokens.as_deref().unwrap_or(auth)).into()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Serialize, Deserialize, Clone)]
struct Event {
    at: u64,
    account: Option<String>,
    action: String,
    detail: String,
}
#[derive(Default, Serialize, Deserialize)]
struct Data {
    events: Vec<Event>,
    // Different active and saved logins can fail independently for the same account.
    denied: HashMap<String, Vec<[u8; 32]>>,
}
impl Data {
    fn trim(&mut self) {
        let t = now();
        self.events.retain(|e| e.at <= t && t - e.at < WEEK);
        self.events.drain(..self.events.len().saturating_sub(LIMIT));
    }
    fn mark(&mut self, id: &str, auth: &[u8], denied: bool) {
        let hash = credential_hash(auth);
        let entries = self.denied.entry(id.into()).or_default();
        entries.retain(|v| *v != hash);
        if denied {
            entries.push(hash);
        }
        entries.drain(..entries.len().saturating_sub(4));
        if entries.is_empty() {
            self.denied.remove(id);
        }
    }
}

pub struct History {
    path: PathBuf,
    data: Mutex<Data>,
    // UI receives only a process-local sequence number for change detection.
    seen: Mutex<(Option<[u8; 32]>, u64)>,
}
impl History {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("auth-status.dpapi");
        let mut data: Data = recovery::checked_path(&path)
            .ok()
            .and_then(|_| fs::read(&path).ok())
            .and_then(|bytes| vault::unprotect(&bytes).ok())
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .unwrap_or_default();
        data.trim();
        Self {
            path,
            data: Mutex::new(data),
            seen: Mutex::default(),
        }
    }
    fn update(&self, f: impl FnOnce(&mut Data)) {
        if let Ok(mut data) = self.data.lock() {
            f(&mut data);
            data.trim();
            if let Ok(bytes) = serde_json::to_vec(&*data)
                && let Ok(cipher) = vault::protect(&bytes)
                && recovery::checked_path(&self.path).is_ok()
            {
                let _ = vault::atomic_write(&self.path, &cipher);
            }
        }
    }
    pub fn observe(&self, auth: Option<&[u8]>) -> u64 {
        let Ok(mut seen) = self.seen.lock() else {
            return 0;
        };
        let stamp = auth.map(|b| Sha256::digest(b).into());
        if seen.0 != stamp {
            seen.0 = stamp;
            seen.1 += 1;
            if seen.1 > 1 {
                self.event(
                    None,
                    "本机登录变化",
                    if stamp.is_none() {
                        "当前未登录"
                    } else {
                        "已检测到新的登录状态"
                    },
                );
            }
        }
        seen.1
    }
    pub fn denied(&self, id: &str, auth: &[u8]) -> bool {
        self.data.lock().ok().is_some_and(|d| {
            d.denied
                .get(id)
                .is_some_and(|v| v.contains(&credential_hash(auth)))
        })
    }
    pub fn has_marker(&self, id: &str) -> bool {
        self.data
            .lock()
            .ok()
            .is_some_and(|d| d.denied.contains_key(id))
    }
    pub fn forget(&self, id: &str) {
        self.update(|d| {
            d.denied.remove(id);
        });
    }
    pub fn event(&self, id: Option<&str>, action: &'static str, detail: &'static str) {
        self.update(|d| d.events.push(event(id, action, detail.to_string())));
    }
    pub fn query(
        &self,
        id: &str,
        action: &'static str,
        auth: Option<&[u8]>,
        err: Option<&UsageQueryError>,
    ) {
        let detail = match err {
            None => "额度读取成功".into(),
            Some(e) => {
                let stage = match e.message.split_once(" · ").map(|v| v.0) {
                    Some("initialize") => "initialize",
                    Some("account/read") => "account/read",
                    Some("account/rateLimits/read") => "account/rateLimits/read",
                    _ => "身份或额度校验",
                };
                let result = if e.message.contains("已撤销") {
                    "TOKEN_REVOKED"
                } else if e.message.contains("刷新令牌已使用") {
                    "REFRESH_TOKEN_REUSED"
                } else if e.message.contains("刷新令牌已过期") {
                    "REFRESH_TOKEN_EXPIRED"
                } else if e.message.contains("-32603") {
                    "RPC -32603"
                } else {
                    e.code
                };
                format!("{stage} · {result}")
            }
        };
        self.update(|d| {
            if let Some(bytes) = auth
                && (err.is_none() || err.is_some_and(|e| e.reauth_required))
            {
                d.mark(id, bytes, err.is_some());
            }
            d.events.push(event(Some(id), action, detail));
        });
    }
}

fn event(id: Option<&str>, action: &'static str, detail: String) -> Event {
    let account = id.map(|id| {
        format!(
            "账号 …{}",
            &format!("{:x}", Sha256::digest(id.as_bytes()))[..6]
        )
    });
    Event {
        at: now(),
        account,
        action: action.into(),
        detail,
    }
}

#[derive(Serialize)]
pub struct Report {
    version: &'static str,
    cli: String,
    events: Vec<Event>,
}

#[tauri::command]
pub async fn get_diagnostics(history: tauri::State<'_, History>) -> Result<Report, String> {
    let cli = crate::discover_runtime()
        .await
        .map(|r| r.codex_version)
        .unwrap_or_default();
    let mut data = history.data.lock().map_err(|_| "无法读取诊断记录")?;
    data.trim();
    Ok(Report {
        version: env!("CARGO_PKG_VERSION"),
        cli,
        events: data.events.iter().rev().cloned().collect(),
    })
}

#[tauri::command]
pub async fn export_diagnostics(
    app: tauri::AppHandle,
    history: tauri::State<'_, History>,
) -> Result<String, String> {
    use std::io::Write;
    let report = get_diagnostics(history).await?;
    let path = app
        .path()
        .download_dir()
        .map_err(|_| "无法找到下载目录")?
        .join(format!("Codex-Hub-Diagnostics-{}.json", now()));
    let mut file = fs::File::create_new(&path).map_err(|_| "无法创建诊断文件，请稍后重试")?;
    let bytes = serde_json::to_vec_pretty(&report).map_err(|_| "生成诊断记录失败")?;
    file.write_all(&bytes).map_err(|_| "保存诊断记录失败")?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_rewrites_do_not_unpause_failed_credentials() {
        let mut data = Data::default();
        data.mark("id", br#"{"tokens":{"access_token":"first"}}"#, true);
        let rewritten = br#"{ "tokens": {"access_token":"first"}, "last_refresh": "new" }"#;
        assert!(data.denied["id"].contains(&credential_hash(rewritten)));
        data.mark("id", rewritten, false);
        assert!(data.denied.is_empty());
    }

    #[test]
    fn generic_errors_never_mark_a_login_and_events_are_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let history = History::load(tmp.path());
        let error =
            UsageQueryError::from("account/read · App Server 请求失败（代码 -32603）".to_string());
        history.query("test", "查询", Some(b"first"), Some(&error));
        assert!(!history.has_marker("test"));
        let mut data = history.data.lock().unwrap();
        assert!(data.events[0].detail.contains("RPC -32603"));
        let mut old = event(None, "历史", String::new());
        old.at = now() - WEEK;
        data.events.push(old);
        data.trim();
        assert_eq!(data.events.len(), 1);
        data.events
            .extend((0..LIMIT).map(|_| event(None, "测试", String::new())));
        data.trim();
        assert_eq!(data.events.len(), LIMIT);
    }

    #[test]
    fn marker_binds_to_one_login_and_report_discards_raw_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let history = History::load(tmp.path());
        let err =
            UsageQueryError::from("account/read · 登录失效，授权已撤销 private-url".to_string());
        history.query("secret-account", "验证", Some(b"first"), Some(&err));
        let reloaded = History::load(tmp.path());
        assert!(reloaded.denied("secret-account", b"first"));
        assert!(!reloaded.denied("secret-account", b"another"));
        let s = serde_json::to_string(&reloaded.data.lock().unwrap().events).unwrap();
        assert!(
            s.contains("TOKEN_REVOKED")
                && !s.contains("private-url")
                && !s.contains("secret-account")
        );
        reloaded.query("secret-account", "手动", Some(b"first"), None);
        assert!(!reloaded.has_marker("secret-account"));
    }
}
