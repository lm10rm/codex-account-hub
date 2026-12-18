//! A read-only subscription lookup. No retries, credential rotation or raw responses in IPC.
use crate::{
    OperationState, compatibility, identity, identity::Identity, recovery, runtime, vault,
};
use reqwest::{Client, RequestBuilder, Url, header, redirect};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::Manager;

const ENDPOINT: &str = "https://chatgpt.com/backend-api/subscriptions";
const INVALID: &str = "订阅服务未提供可核对的本期截止时间。";
const AUTH: &str = "暂时无法核对订阅账号，请先刷新额度。";
const NETWORK: &str = "暂时无法连接订阅服务，请稍后重试。";
const LIMIT: usize = 128 * 1024;
const CACHE: &str = "subscription-cache.dpapi";
const CHANGED: &str = "查询期间账号或登录状态已变化，已忽略本次结果。";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OnlineSubscription {
    account_id: String,
    until: u64,
    checked_at: u64,
    will_renew: Option<bool>,
    is_delinquent: Option<bool>,
    grace_until: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// The caller supplies a validated auth file and a local account hash, never an address or headers.
fn request(auth: &[u8], expected: &str) -> Result<(Identity, RequestBuilder), String> {
    let id = identity::parse(auth).map_err(|_| AUTH)?;
    if id.key != expected
        || id.workspace.len() > 256
        || !id
            .workspace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(AUTH.into());
    }
    let doc: Value = serde_json::from_slice(auth).map_err(|_| AUTH)?;
    let token = doc["tokens"]["access_token"].as_str().ok_or(AUTH)?;
    let mut workspace = header::HeaderValue::from_str(&id.workspace).map_err(|_| AUTH)?;
    workspace.set_sensitive(true);
    let mut url = Url::parse(ENDPOINT).map_err(|_| NETWORK)?;
    url.query_pairs_mut()
        .append_pair("account_id", &id.workspace);
    let client = Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http1_only()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("Codex-Account-Hub/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| NETWORK)?;
    let request = client
        .get(url)
        .bearer_auth(token)
        .header(header::ACCEPT, "application/json")
        .header("ChatGPT-Account-ID", workspace)
        .header("OpenAI-Beta", "codex-1")
        .header("Originator", "codex_account_hub");
    Ok((id, request))
}

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "订阅查询超时，请稍后重试。"
    } else {
        NETWORK
    }
    .into()
}

async fn fetch(request: RequestBuilder) -> Result<Value, String> {
    let mut response = request.send().await.map_err(network_error)?;
    match response.status().as_u16() {
        200 => {}
        401 => return Err("登录状态需要更新，请先刷新额度后再试。".into()),
        403 => return Err("订阅服务拒绝访问，暂时无法核对日期。".into()),
        429 => return Err("订阅查询过于频繁，请稍后重试。".into()),
        500..=599 => return Err("订阅服务暂时不可用，请稍后重试。".into()),
        _ => return Err(INVALID.into()),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err(INVALID.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID.into())
}

fn instant(v: &Value) -> Option<u64> {
    if let Some(seconds) = identity::timestamp(v) {
        return Some(seconds);
    }
    let n = v.as_u64().or_else(|| v.as_str()?.parse().ok())?;
    match n {
        946_684_800..=253_402_300_799 => Some(n),
        946_684_800_000..=253_402_300_799_999 => Some(n / 1000),
        _ => None,
    }
}

fn parse(value: &Value, id: &Identity) -> Result<OnlineSubscription, String> {
    for (name, expected) in [
        ("account_id", &id.workspace),
        ("chatgpt_account_id", &id.workspace),
        ("user_id", &id.user),
        ("chatgpt_user_id", &id.user),
    ] {
        if !value[name].is_null() && value[name].as_str() != Some(expected.as_str()) {
            return Err(AUTH.into());
        }
    }
    let until = instant(&value["active_until"]).ok_or(INVALID)?;
    if instant(&value["active_start"]).is_some_and(|start| start >= until) {
        return Err(INVALID.into());
    }
    Ok(OnlineSubscription {
        account_id: id.key.clone(),
        until,
        checked_at: now(),
        will_renew: value["will_renew"].as_bool(),
        is_delinquent: value["is_delinquent"].as_bool(),
        grace_until: instant(&value["grace_period_end_timestamp"]).filter(|t| *t > until),
    })
}

type Records = HashMap<String, OnlineSubscription>;

#[derive(Default)]
pub(crate) struct Subscriptions {
    // Never hold the account operation lock while waiting for HTTP.
    slot: tokio::sync::Mutex<()>,
    records: Mutex<Records>,
}

impl Subscriptions {
    pub(crate) fn load(dir: &Path) -> Self {
        let path = dir.join(CACHE);
        let mut records: Records = recovery::checked_path(&path)
            .ok()
            .and_then(|_| fs::metadata(&path).ok())
            .filter(|metadata| metadata.len() <= 4 * 1024 * 1024)
            .and_then(|_| fs::read(path).ok())
            .and_then(|bytes| vault::unprotect(&bytes).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let clock = now();
        records.retain(|key, item| {
            key == &item.account_id
                && (1..=clock).contains(&item.checked_at)
                && (1..=253_402_300_799).contains(&item.until)
        });
        Self {
            records: Mutex::new(records),
            ..Self::default()
        }
    }

    fn update(
        &self,
        dir: &Path,
        id: &str,
        entry: Option<OnlineSubscription>,
    ) -> Result<(), String> {
        let mut records = self.records.lock().map_err(|_| "订阅缓存不可用")?;
        match entry {
            Some(item) if item.account_id == id => {
                records.insert(id.to_owned(), item);
            }
            Some(_) => return Err(CHANGED.into()),
            None => {
                records.remove(id);
            }
        }
        let bytes = serde_json::to_vec(&*records).map_err(|_| "无法保存订阅缓存")?;
        vault::atomic_write(&dir.join(CACHE), &vault::protect(&bytes)?)
    }

    pub(crate) fn remove(&self, dir: &Path, id: &str) -> Result<(), String> {
        self.update(dir, id, None)
    }
}

// Always use the live file for the current account. Saved accounts are decrypted in
// memory only, without creating a temporary home or writing back any credentials.
fn account_auth(dir: &Path, home: &str, key: &str) -> Result<(Vec<u8>, u64), String> {
    recovery::ensure_no_pending(dir).map_err(|_| AUTH)?;
    let account = vault::find_account(dir, key).map_err(|_| AUTH)?;
    let access = compatibility::inspect(home);
    if access.reason.is_some() {
        return Err(AUTH.into());
    }
    let bytes = if access.current.as_deref() == Some(key) {
        vault::read_optional_auth(home)
            .map_err(|_| AUTH)?
            .ok_or(AUTH)?
    } else {
        vault::load_saved_auth(dir, key).map_err(|_| AUTH)?
    };
    Ok((bytes, account.imported_at))
}

#[tauri::command]
pub(crate) async fn load_subscription_cache(
    app: tauri::AppHandle,
    operation: tauri::State<'_, OperationState>,
    subscriptions: tauri::State<'_, Subscriptions>,
) -> Result<Records, String> {
    let _guard = operation.gate.read().await;
    let dir = app.path().app_data_dir().map_err(|_| AUTH)?;
    let accounts = vault::list_accounts(&dir).map_err(|_| AUTH)?;
    let records = subscriptions.records.lock().map_err(|_| "订阅缓存不可用")?;
    Ok(accounts
        .iter()
        .filter(|a| !a.identity_pending)
        .filter_map(|a| records.get(&a.id).map(|item| (a.id.clone(), item.clone())))
        .collect())
}

#[tauri::command]
pub(crate) async fn query_subscription(
    account_id: String,
    app: tauri::AppHandle,
    operation: tauri::State<'_, OperationState>,
    subscriptions: tauri::State<'_, Subscriptions>,
) -> Result<OnlineSubscription, String> {
    let _slot = subscriptions
        .slot
        .try_lock()
        .map_err(|_| "订阅查询正在进行，请稍后重试。")?;
    let dir = app.path().app_data_dir().map_err(|_| AUTH)?;
    let home = runtime::codex_home().map_err(|_| AUTH)?;
    let (id, outbound, imported_at) = {
        let _guard = operation.gate.read().await;
        let (auth, imported_at) = account_auth(&dir, &home, &account_id)?;
        if app
            .state::<crate::diagnostics::History>()
            .denied(&account_id, &auth)
        {
            return Err("授权已失效，已暂停订阅查询。请先手动验证或重新授权。".into());
        }
        let (id, outbound) = request(&auth, &account_id)?;
        (id, outbound, imported_at)
    };
    let item = parse(&fetch(outbound).await?, &id)?;
    let _guard = operation.gate.read().await;
    let (current, imported) = account_auth(&dir, &home, &account_id).map_err(|_| CHANGED)?;
    if imported_at != imported || identity::parse(&current).map_err(|_| CHANGED)? != id {
        return Err(CHANGED.into());
    }
    // A failed disk write must not hide a valid response or fail an unrelated account operation.
    let _ = subscriptions.update(&dir, &account_id, Some(item.clone()));
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Identity {
        identity::parse(&identity::fixture(
            "private-user",
            "private-team",
            "private-login",
        ))
        .unwrap()
    }

    #[test]
    fn fixed_get_request_is_bound_to_the_expected_identity() {
        let auth = identity::fixture("private-user", "private-team", "private-login");
        let (_, outbound) = request(&auth, &fixture().key).unwrap();
        let built = outbound.build().unwrap();
        assert_eq!(built.method(), reqwest::Method::GET);
        assert_eq!(
            built.url().as_str(),
            "https://chatgpt.com/backend-api/subscriptions?account_id=private-team"
        );
        assert!(built.body().is_none());
        assert!(built.headers()[header::AUTHORIZATION].is_sensitive());
        assert!(built.headers()["chatgpt-account-id"].is_sensitive());
        assert!(request(&auth, "another-key").is_err());
        let injected = identity::fixture("user", "team&account_id=other", "login");
        assert!(request(&injected, &identity::parse(&injected).unwrap().key).is_err());
    }

    #[test]
    fn subscription_and_grace_are_distinct_and_only_safe_metadata_leaves_rust() {
        let id = fixture();
        let item = parse(
            &json!({
                "account_id":"private-team", "user_id":"private-user",
                "active_start":"2024-12-01T00:00:00Z",
                "active_until":"2025-01-01T08:00:00+08:00",
                "grace_period_end_timestamp":1736294400000_u64,
                "will_renew":false, "is_delinquent":true, "extra":"private-value"
            }),
            &id,
        )
        .unwrap();
        let safe = serde_json::to_value(&item).unwrap();
        assert_eq!(
            safe,
            json!({"accountId":id.key,"until":1735689600,"checkedAt":item.checked_at,
            "willRenew":false,"isDelinquent":true,"graceUntil":1736294400})
        );
        assert!(!safe.to_string().contains("private"));
        let minimal = parse(
            &json!({"active_until":1735689600,"grace_period_end_timestamp":1735689599}),
            &id,
        )
        .unwrap();
        assert!(
            minimal.grace_until.is_none()
                && minimal.is_delinquent.is_none()
                && minimal.will_renew.is_none()
        );
    }

    #[test]
    fn reject_ambiguous_dates_wrong_accounts_and_unrelated_timestamps() {
        for bad in [
            json!({"active_until":1735689600,"account_id":"wrong"}),
            json!({"active_until":1735689600,"user_id":"wrong"}),
            json!({"active_until":1735689600,"active_start":1735689601}),
            json!({"active_until":"2025-01-01T12:00:00"}),
            json!({"active_until":"2025-01-01"}),
            json!({"active_until":null,"grace_period_end_timestamp":1735689600}),
            json!({"exp":1735689600,"resetsAt":1735689600}),
        ] {
            assert!(parse(&bad, &fixture()).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn encrypted_cache_is_independent_of_auth_and_is_cleared_on_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let cache = Subscriptions::default();
        let id = fixture();
        let item = parse(&json!({"active_until":1735689600}), &id).unwrap();
        assert!(cache.update(path, "wrong", Some(item.clone())).is_err());
        cache.update(path, &id.key, Some(item)).unwrap();
        let encrypted = fs::read(path.join(CACHE)).unwrap();
        assert!(!String::from_utf8_lossy(&encrypted).contains(&id.key));
        let loaded = Subscriptions::load(path);
        assert_eq!(loaded.records.lock().unwrap()[&id.key].until, 1735689600);
        loaded.remove(path, &id.key).unwrap();
        assert!(Subscriptions::load(path).records.lock().unwrap().is_empty());
        fs::write(path.join(CACHE), b"not a cache").unwrap();
        assert!(Subscriptions::load(path).records.lock().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn current_and_saved_logins_are_read_without_replacing_auth_or_creating_plaintext() {
        let data = tempfile::tempdir().unwrap();
        let main = tempfile::tempdir().unwrap();
        let home = main.path().to_str().unwrap();
        let path = main.path().join("auth.json");
        let saved = identity::fixture("first", "team", "saved");
        fs::write(&path, &saved).unwrap();
        let a = vault::import_current(data.path(), home, None, None).unwrap();
        let current = identity::fixture("second", "team", "original");
        fs::write(&path, &current).unwrap();
        let b = vault::import_current(data.path(), home, None, None).unwrap();
        let renewed = identity::fixture("second", "team", "new-login");
        fs::write(&path, &renewed).unwrap();
        assert_eq!(account_auth(data.path(), home, &a.id).unwrap().0, saved);
        assert_eq!(account_auth(data.path(), home, &b.id).unwrap().0, renewed);
        assert!(!a.runtime_home(data.path()).join("auth.json").exists());
        assert_eq!(fs::read(&path).unwrap(), renewed);
        vault::delete_account(data.path(), &a.id, Some(&b.id)).unwrap();
        assert!(account_auth(data.path(), home, &a.id).is_err());
    }
}
