use serde_json::{Value, json};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::{Duration, timeout};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

use crate::quota::to_snapshot;
pub use crate::quota::{AccountInfo, UsageSnapshot};
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq)]
pub enum Read {
    Account,
    Full,
    Background,
}

pub async fn diagnose(codex_path: &str) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|_| "无法创建临时目录")?;
    let home = dir.path().to_str().ok_or("临时目录无效")?;
    let mut server = AppServerProcess::start(codex_path, home).await?;
    let result = server.initialize(home).await;
    server.stop().await?;
    result
}

pub async fn query_usage_owned(
    codex_path: &str,
    codex_home: &str,
    isolated: bool,
    background: bool,
) -> Result<UsageSnapshot, String> {
    query_owned(
        codex_path,
        codex_home,
        isolated,
        if background {
            Read::Background
        } else {
            Read::Full
        },
    )
    .await
}

pub async fn verify_account(
    codex_path: &str,
    codex_home: &str,
    isolated: bool,
) -> Result<UsageSnapshot, String> {
    query_owned(codex_path, codex_home, isolated, Read::Account).await
}

async fn query_owned(
    codex_path: &str,
    codex_home: &str,
    isolated: bool,
    mode: Read,
) -> Result<UsageSnapshot, String> {
    crate::compatibility::writable(codex_home)?;
    let identity = crate::vault::current_identity(codex_home)?;
    let snapshot = query_for_home(codex_home, async {
        let mut process = AppServerProcess::start(codex_path, codex_home).await?;
        if isolated
            && let Err(error) = crate::recovery::record_child(
                std::path::Path::new(codex_home),
                process.child.id().ok_or("查询进程已退出")?,
            )
        {
            let _ = process.stop().await;
            return Err(error);
        }
        let result = process.query(codex_home, &identity, mode).await;
        process.stop().await?;
        if isolated {
            crate::recovery::clear_child(std::path::Path::new(codex_home))?;
        }
        result
    })
    .await?;
    if crate::vault::current_identity(codex_home)? != identity {
        return Err("查询期间账号已变化，请重试".into());
    }
    Ok(snapshot)
}

async fn query_for_home(
    codex_home: &str,
    query: impl std::future::Future<Output = Result<UsageSnapshot, String>>,
) -> Result<UsageSnapshot, String> {
    let before = crate::vault::current_identity(codex_home)?;
    let result = query.await;
    let plan = result
        .as_ref()
        .ok()
        .and_then(|s| s.account.as_ref())
        .and_then(|a| a.plan_type.as_deref());
    // The query can rotate credentials. Check the identity and read dates from
    // the very same post-query file, including in an isolated account home.
    let (_, subscription) = crate::vault::read_optional_auth(codex_home)
        .ok()
        .flatten()
        .and_then(|bytes| crate::identity::parse_with_subscription(&bytes, plan).ok())
        .filter(|(after, _)| after == &before)
        .ok_or("查询期间账号已变化，已丢弃本次结果，请重新刷新")?;
    let mut snapshot = result?;
    snapshot.account_id = before.key;
    if let Some(account) = &mut snapshot.account {
        account.subscription = subscription;
    }
    Ok(snapshot)
}

struct AppServerProcess {
    _job: crate::child_process::ChildJob,
    child: Child,
    stdin: tokio::process::ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl AppServerProcess {
    async fn start(codex_path: &str, codex_home: &str) -> Result<Self, String> {
        let mut child = Command::new(codex_path)
            .args(["app-server", "--stdio"])
            .env("CODEX_HOME", codex_home)
            .current_dir(codex_home)
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .creation_flags_no_window()
            .spawn()
            .map_err(|error| format!("无法启动 Codex App Server：{error}"))?;

        let job = match crate::child_process::ChildJob::attach(child.id().ok_or("查询进程已退出")?)
        {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill().await;
                return Err(error);
            }
        };

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "无法连接 App Server stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "无法连接 App Server stdout".to_string())?;

        Ok(Self {
            _job: job,
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
        })
    }

    async fn initialize(&mut self, home: &str) -> Result<(), String> {
        self.send(json!({
            "method": "initialize",
            "id": 1,
            "params": {
                "clientInfo": {
                    "name": "codex_account_hub",
                    "title": "Codex Account Hub",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": {}
            }
        }))
        .await?;
        verify_home(&self.wait_for_result(1).await?, home)?;
        self.send(json!({ "method": "initialized", "params": {} }))
            .await
    }
    async fn query(
        &mut self,
        home: &str,
        id: &crate::identity::Identity,
        mode: Read,
    ) -> Result<UsageSnapshot, String> {
        self.initialize(home).await?;

        self.send(json!({
            "method": "account/read",
            "id": 2,
            "params": { "refreshToken": false }
        }))
        .await?;
        let account_result = self.wait_for_result(2).await?;
        check_account(&account_result, id)?;
        if mode == Read::Account {
            return Ok(to_snapshot(&account_result, &Value::Null));
        }

        self.send(json!({
            "method": "account/rateLimits/read",
            "id": 3,
            "params": if mode == Read::Background {json!({"excludeResetCreditDetails":true})} else {json!({})}
        }))
        .await?;
        let usage_result = match self.wait_for_result(3).await {
            Err(e) if mode == Read::Background && e == INVALID_PARAMS => {
                self.send(json!({"method":"account/rateLimits/read","id":4,"params":{}}))
                    .await?;
                self.wait_for_result(4).await?
            }
            result => result?,
        };

        verify_report(&usage_result, id)?;
        let snapshot = to_snapshot(&account_result, &usage_result);
        snapshot.validate()?;
        Ok(snapshot)
    }

    async fn send(&mut self, message: Value) -> Result<(), String> {
        let mut line = serde_json::to_vec(&message).map_err(|error| error.to_string())?;
        line.push(b'\n');
        self.stdin
            .write_all(&line)
            .await
            .map_err(|error| format!("App Server 写入失败：{error}"))?;
        self.stdin.flush().await.map_err(|error| error.to_string())
    }

    async fn wait_for_result(&mut self, id: u64) -> Result<Value, String> {
        timeout(REQUEST_TIMEOUT, async {
            while let Some(line) = self
                .lines
                .next_line()
                .await
                .map_err(|error| error.to_string())?
            {
                let message: Value = match serde_json::from_str(&line) {
                    Ok(value) => value,
                    Err(_) => continue,
                };
                if message.get("method").is_some()
                    || message.get("id").and_then(Value::as_u64) != Some(id)
                {
                    continue;
                }
                if let Some(error) = message.get("error") {
                    let code = error.get("code").and_then(Value::as_i64);
                    let text = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("未知错误");
                    return Err(safe_rpc_error(code, text));
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| "App Server 响应缺少 result".to_string());
            }
            Err("App Server 在响应前退出".to_string())
        })
        .await
        .map_err(|_| "App Server 请求超时".to_string())?
    }

    async fn stop(&mut self) -> Result<(), String> {
        let _ = self.stdin.shutdown().await;
        match timeout(Duration::from_millis(800), self.child.wait()).await {
            Ok(Ok(_)) => Ok(()),
            _ => self
                .child
                .kill()
                .await
                .map_err(|error| format!("无法确认查询进程退出：{error}")),
        }
    }
}

fn verify_home(result: &Value, expected: &str) -> Result<(), String> {
    let actual = result
        .get("codexHome")
        .and_then(Value::as_str)
        .ok_or("Codex 协议不兼容：初始化缺少认证目录")?;
    let resolve = |v: &str| std::fs::canonicalize(v).map_err(|_| "无法核对 Codex 认证目录");
    if resolve(actual)? != resolve(expected)? {
        return Err("App Server 使用了其他认证目录，已中止操作".into());
    }
    Ok(())
}

fn check_account(account: &Value, id: &crate::identity::Identity) -> Result<(), String> {
    match account.get("account") {
        Some(Value::Null) => return Err("未登录 ChatGPT，请重新授权".into()),
        Some(v) if v.get("type").and_then(Value::as_str) == Some("chatgpt") => {}
        _ => return Err("Codex 认证方式或协议不兼容，仅支持 ChatGPT 登录".into()),
    }
    verify_report(account, id)?;
    verify_report(&account["account"], id)
}

fn verify_report(value: &Value, id: &crate::identity::Identity) -> Result<(), String> {
    for field in ["accountId", "account_id"] {
        check_id(value, field, &id.workspace)?;
    }
    for field in ["userId", "user_id"] {
        check_id(value, field, &id.user)?;
    }
    Ok(())
}

fn check_id(value: &Value, key: &str, expected: &str) -> Result<(), String> {
    if let Some(v) = value.get(key)
        && !v.is_null()
        && v.as_str() != Some(expected)
    {
        return Err("查询期间账号已变化，服务端身份不一致，已丢弃响应".into());
    }
    Ok(())
}

const INVALID_PARAMS: &str = "Codex 协议不兼容，请求参数不受支持";

fn safe_rpc_error(code: Option<i64>, text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if code == Some(401)
        || [
            "unauthorized",
            "401",
            "invalid_grant",
            "refresh_token_reused",
            "refresh_token_expired",
            "refresh_token_invalidated",
            "token expired",
            "not logged in",
            "authentication required",
            "authentication failed",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        "登录失效，请重新授权".into()
    } else if code == Some(-32602) {
        INVALID_PARAMS.into()
    } else if code == Some(-32601) {
        "Codex 协议不兼容，请检查 CLI 版本".into()
    } else if [
        "timeout",
        "timed out",
        "network",
        "connection",
        "dns",
        "error sending request",
        "failed to connect",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        "App Server 网络连接失败，请稍后重试".into()
    } else {
        format!("App Server 请求失败（代码 {}）", code.unwrap_or_default())
    }
}

trait CommandWindowsExt {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl CommandWindowsExt for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            self.creation_flags(0x08000000);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_reported_user_workspace_and_sanitizes_failures() {
        let id = crate::identity::parse(&crate::identity::fixture("user", "org", "s")).unwrap();
        assert!(check_account(&json!({"account":null}), &id).is_err());
        assert!(
            check_account(
                &json!({"account":{"type":"chatgpt"},"userId":"another"}),
                &id
            )
            .is_err()
        );
        assert!(check_account(&json!({"account":{"type":"chatgpt"}}), &id).is_ok());
        assert!(check_id(&json!({"accountId":"other"}), "accountId", &id.workspace).is_err());
        assert!(!safe_rpc_error(None, "opaque-secret").contains("opaque-secret"));
        assert!(verify_report(&json!({"account_id":"another"}), &id).is_err());
        assert!(
            check_account(
                &json!({"account":{"type":"chatgpt","userId":"another"}}),
                &id
            )
            .is_err()
        );
        assert!(verify_report(&json!({"accountId":"org","userId":"user"}), &id).is_ok());
        assert_eq!(safe_rpc_error(Some(-32602), "details"), INVALID_PARAMS);
    }

    #[test]
    #[ignore = "official initialize only in a disposable, empty Home"]
    fn isolated_runtime_handshake() {
        tauri::async_runtime::block_on(async {
            let runtime = crate::runtime::discover_runtime().unwrap();
            diagnose(&runtime.codex_path).await.unwrap();
        });
    }

    #[test]
    fn subscription_uses_post_query_credentials_and_only_exposes_dates() {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("auth.json");
            let original = crate::identity::fixture("user-secret", "team-secret", "login-secret");
            std::fs::write(&path, &original).unwrap();
            let mut refreshed: Value = serde_json::from_slice(&original).unwrap();
            let payload = json!({"https://api.openai.com/auth": {
                "chatgpt_user_id":"user-secret", "chatgpt_account_id":"team-secret",
                "chatgpt_plan_type":"plus",
                "chatgpt_subscription_active_until":"2025-01-01T01:02:03.000+00:00",
                "chatgpt_subscription_last_checked":"2024-12-31T16:00:00-08:00"
            }});
            let body = URL_SAFE_NO_PAD.encode(payload.to_string());
            refreshed["tokens"]["id_token"] = json!(format!("test.{body}.test"));
            let account = json!({"account":{"type":"chatgpt", "planType":"PLUS"}});
            let snapshot = query_for_home(dir.path().to_str().unwrap(), async {
                std::fs::write(&path, refreshed.to_string()).unwrap();
                Ok(to_snapshot(&account, &Value::Null))
            })
            .await
            .unwrap();
            let output = serde_json::to_value(snapshot).unwrap();
            assert_eq!(
                output["account"]["subscription"],
                json!({"until":1735693323, "checkedAt":1735689600})
            );
            let encoded = output.to_string();
            assert!(!encoded.contains("-secret") && !encoded.contains(&body));
        });
    }

    #[test]
    fn rejects_usage_when_login_disappears_during_query() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("auth.json");
            std::fs::write(&path, crate::identity::fixture("user", "team", "s")).unwrap();
            let result = query_for_home(dir.path().to_str().unwrap(), async {
                std::fs::remove_file(&path).unwrap();
                Ok(to_snapshot(&json!({}), &json!({})))
            })
            .await;
            assert!(result.unwrap_err().contains("查询期间账号已变化"));
        });
    }

    #[test]
    fn binds_results_to_auth_identity_and_rejects_external_switch() {
        tauri::async_runtime::block_on(async {
            let home = std::env::temp_dir().join(format!(
                "codex-hub-query-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&home).unwrap();
            let a = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"fixture-a","account_id":"account-a"}}"#;
            let a_refreshed =
                br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"fixture-renewed","account_id":"account-a"}}"#;
            let b = br#"{"tokens":{"id_token":"test.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlciJ9fQ.test","access_token":"fixture-b","account_id":"account-b"}}"#;
            std::fs::write(home.join("auth.json"), a).unwrap();
            let expected = crate::vault::current_account_id(home.to_str().unwrap()).unwrap();
            let snapshot = query_for_home(home.to_str().unwrap(), async {
                std::fs::write(home.join("auth.json"), a_refreshed).unwrap();
                Ok(to_snapshot(&json!({}), &json!({})))
            })
            .await
            .unwrap();
            assert_eq!(snapshot.account_id, expected);
            let result = query_for_home(home.to_str().unwrap(), async {
                std::fs::write(home.join("auth.json"), b).unwrap();
                Ok(to_snapshot(&json!({}), &json!({})))
            })
            .await;
            assert!(result.unwrap_err().contains("查询期间账号已变化"));
            assert_eq!(home.parent(), Some(std::env::temp_dir().as_path()));
            std::fs::remove_dir_all(home).unwrap();
        });
    }

    #[test]
    fn parses_camel_case_usage() {
        let account = json!({
            "account": { "type": "chatgpt", "email": "alice@example.com", "planType": "plus" }
        });
        let usage = json!({
            "rateLimits": {
                "primary": { "usedPercent": 63.0, "windowDurationMins": 300, "resetsAt": 1000 },
                "secondary": null,
                "rateLimitReachedType": null
            },
            "rateLimitResetCredits": { "availableCount": 3 }
        });
        let snapshot = to_snapshot(&account, &usage);
        assert_eq!(
            snapshot.account.unwrap().email.as_deref(),
            Some("a***@example.com")
        );
        assert_eq!(snapshot.primary.unwrap().remaining_percent, Some(37.0));
        assert_eq!(snapshot.reset_credits_available, Some(3));
    }
}
