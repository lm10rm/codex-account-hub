use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, Lines};
use tokio::time::{Instant, timeout, timeout_at};

pub const CANCELLED: &str = "登录已取消";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
const EXPIRED: &str = "登录链接已过期，请重新生成链接";
const FAILED: &str = "登录未完成，请重新生成链接后重试";
const STOPPED: &str = "登录服务已停止，请重新生成链接";
const NOT_READY: &str = "登录链接尚未生成或登录已结束";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub request_id: String,
    pub phase: &'static str,
}

// Only Progress can cross IPC. Keep the authorization URL scoped to this task
// in the backend, without serializing it into progress events or errors.
struct Active {
    progress: Progress,
    link: Option<(String, Instant)>,
}

#[derive(Default)]
pub struct LoginState(Mutex<Option<Active>>);

pub struct Session {
    state: Arc<LoginState>,
    request_id: String,
}

impl LoginState {
    pub fn begin(self: &Arc<Self>, request_id: String) -> Result<Session, String> {
        if request_id.is_empty() || request_id.len() > 80 {
            return Err("登录请求标识无效".into());
        }
        let mut active = self.0.lock().map_err(|_| "登录状态不可用")?;
        if active.is_some() {
            return Err("已有登录进行中".into());
        }
        *active = Some(Active {
            progress: Progress {
                request_id: request_id.clone(),
                phase: "queued",
            },
            link: None,
        });
        Ok(Session {
            state: self.clone(),
            request_id,
        })
    }

    pub fn cancel(&self, request_id: &str) -> Result<bool, String> {
        let mut active = self.0.lock().map_err(|_| "登录状态不可用")?;
        if let Some(task) = active.as_mut()
            && task.progress.request_id == request_id
            && task.progress.phase != "saving"
        {
            task.progress.phase = "cancelling";
            task.link = None;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn auth_url(&self, request_id: &str) -> Result<String, String> {
        let active = self.0.lock().map_err(|_| "登录状态不可用")?;
        let (url, until) = active
            .as_ref()
            .filter(|t| t.progress.request_id == request_id && t.progress.phase == "ready")
            .and_then(|t| t.link.as_ref())
            .ok_or(NOT_READY)?;
        if Instant::now() >= *until {
            return Err(EXPIRED.into());
        }
        Ok(url.clone())
    }
}

impl Session {
    pub fn phase(&self, phase: &'static str) -> Result<Progress, String> {
        let mut active = self.state.0.lock().map_err(|_| "登录状态不可用")?;
        let task = active.as_mut().ok_or("登录已经结束")?;
        if task.progress.phase == "cancelling" {
            return Err(CANCELLED.into());
        }
        if phase != "ready" {
            task.link = None;
        }
        task.progress.phase = phase;
        Ok(task.progress.clone())
    }

    pub fn check(&self) -> Result<(), String> {
        let active = self.state.0.lock().map_err(|_| "登录状态不可用")?;
        if active
            .as_ref()
            .is_none_or(|task| task.progress.phase == "cancelling")
        {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }

    pub async fn wait<T>(&self, future: impl std::future::Future<Output = T>) -> Result<T, String> {
        let mut future = std::pin::pin!(future);
        loop {
            self.check()?;
            if let Ok(result) = timeout(Duration::from_millis(50), &mut future).await {
                self.check()?;
                return Ok(result);
            }
        }
    }

    pub(super) async fn authorize(
        &self,
        login_id: &str,
        url: &str,
        lines: &mut Lines<impl AsyncBufRead + Unpin>,
        notify: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        crate::login_browser::validate_url(url)?;
        let until = Instant::now() + LOGIN_TIMEOUT;
        {
            let mut active = self.state.0.lock().map_err(|_| "登录状态不可用")?;
            let task = active.as_mut().ok_or(NOT_READY)?;
            if task.progress.phase == "cancelling" {
                return Err(CANCELLED.into());
            }
            task.link = Some((url.to_owned(), until));
        }
        let result = self
            .wait(timeout_at(until, async {
                notify()?;
                wait_for_completion(lines, login_id).await
            }))
            .await;
        // Do this before waiting for server shutdown or verification.
        if let Some(task) = self.state.0.lock().map_err(|_| "登录状态不可用")?.as_mut() {
            task.link = None;
        }
        result?.map_err(|_| EXPIRED.to_string())?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut active) = self.state.0.lock()
            && active
                .as_ref()
                .is_some_and(|task| task.progress.request_id == self.request_id)
        {
            *active = None;
        }
    }
}

pub async fn run(
    codex_path: &str,
    login_home: &Path,
    session: &Session,
    app: &tauri::AppHandle,
) -> Result<(), String> {
    session.check()?;
    // A login must never replace a pre-existing login in the desktop's home.
    crate::recovery::checked_path(login_home)?;
    if std::fs::read_dir(login_home)
        .map_err(|_| "无法检查独立登录目录")?
        .next()
        .is_some()
    {
        return Err("独立登录目录非空，请重新生成链接".into());
    }
    let home = login_home.to_str().ok_or("独立登录目录无效")?;
    crate::compatibility::writable(home)?;
    crate::app_server::login(codex_path, home, session, || {
        crate::login_phase(app, session, "ready")
    })
    .await
}

pub(super) fn parse_start(start: &Value) -> Result<(&str, &str), String> {
    if start["type"] == "chatgpt"
        && let Some(id) = start["loginId"].as_str().filter(|s| !s.trim().is_empty())
        && let Some(url) = start["authUrl"].as_str().filter(|s| !s.trim().is_empty())
    {
        return Ok((id, url));
    }
    Err("Codex 未返回有效的 ChatGPT 登录链接，请检查版本后重试".into())
}

async fn wait_for_completion(
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
    login_id: &str,
) -> Result<(), String> {
    // A ready server also emits unrelated notifications. Only an exact match
    // for the server-issued login ID can authorize the subsequent identity check.
    while let Some(line) = lines.next_line().await.map_err(|_| STOPPED)? {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id").is_some()
            || message["method"] != "account/login/completed"
            || message["params"]["loginId"] != login_id
        {
            continue;
        }
        let params = &message["params"];
        return if params["success"] == true && params["error"].is_null() {
            Ok(())
        } else if params["error"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("Login timed out"))
        {
            Err(EXPIRED.into())
        } else {
            Err(FAILED.into())
        };
    }
    Err(STOPPED.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::AsyncBufReadExt;

    const TEST_URL: &str = "https://auth.openai.com/oauth/authorize?state=fake";

    #[test]
    fn link_is_private_and_available_only_to_current_ready_request() {
        tauri::async_runtime::block_on(async {
            let state = Arc::new(LoginState::default());
            let session = state.begin("request".into()).unwrap();
            assert!(state.auth_url("request").is_err());
            let messages = br#"{"method":"account/login/completed","params":{"loginId":"other","success":false}}
{"method":"account/login/completed","params":{"loginId":"active","success":true,"error":null}}
"#;
            session
                .authorize("active", TEST_URL, &mut messages.as_slice().lines(), || {
                    let progress = session.phase("ready")?;
                    assert_eq!(
                        serde_json::to_value(&progress).unwrap(),
                        json!({"requestId":"request","phase":"ready"}),
                    );
                    assert!(state.auth_url("previous").is_err());
                    assert_eq!(state.auth_url("request")?, TEST_URL);
                    Ok(())
                })
                .await
                .unwrap();
            assert!(state.auth_url("request").is_err());
        });
    }

    #[test]
    fn expired_link_is_unavailable_even_before_the_waiter_wakes() {
        let state = Arc::new(LoginState::default());
        let session = state.begin("request".into()).unwrap();
        session.phase("ready").unwrap();
        state.0.lock().unwrap().as_mut().unwrap().link = Some((TEST_URL.into(), Instant::now()));
        assert_eq!(state.auth_url("request").unwrap_err(), EXPIRED);
    }

    #[test]
    fn cancellation_with_pending_callback_immediately_invalidates_link() {
        tauri::async_runtime::block_on(async {
            let state = Arc::new(LoginState::default());
            let session = state.begin("request".into()).unwrap();
            let (reader, _writer) = tokio::io::duplex(64);
            let mut lines = tokio::io::BufReader::new(reader).lines();
            let wait = session.authorize("active", TEST_URL, &mut lines, || {
                session.phase("ready")?;
                assert!(state.cancel("request")?);
                assert!(state.auth_url("request").is_err());
                Ok(())
            });
            assert_eq!(
                timeout(Duration::from_secs(2), wait)
                    .await
                    .unwrap()
                    .unwrap_err(),
                CANCELLED
            );
            assert!(state.auth_url("request").is_err());
        });
    }

    #[test]
    fn invalid_destination_is_rejected_before_ready() {
        tauri::async_runtime::block_on(async {
            let state = Arc::new(LoginState::default());
            let session = state.begin("request".into()).unwrap();
            let failure = session
                .authorize(
                    "active",
                    "https://example.invalid/?state=secret",
                    &mut tokio::io::empty().lines(),
                    || panic!("unexpected ready event"),
                )
                .await
                .unwrap_err();
            assert!(!failure.contains("secret"));
            assert!(state.auth_url("request").is_err());
        });
    }

    #[test]
    fn only_accepts_chatgpt_login_with_server_id_and_url() {
        let start = json!({"type":"chatgpt", "loginId":"active", "authUrl":"secret"});
        assert_eq!(parse_start(&start).unwrap(), ("active", "secret"));
        for (key, value) in [
            ("type", json!("apiKey")),
            ("loginId", json!(" ")),
            ("loginId", Value::Null),
            ("authUrl", json!("")),
            ("authUrl", Value::Null),
        ] {
            let mut malformed = start.clone();
            malformed[key] = value;
            assert!(!parse_start(&malformed).unwrap_err().contains("secret"));
        }
    }

    #[test]
    fn completion_requires_exact_notification_and_does_not_echo_errors() {
        tauri::async_runtime::block_on(async {
            let ignored = br#"invalid json
{"id":3,"method":"account/login/completed","params":{"loginId":"active","success":true}}
{"method":"account/login/completed","params":{"loginId":"earlier","success":true}}
{"method":"account/login/completed","params":{"loginId":null,"success":true}}
{"method":"account/updated","params":{"loginId":"active","success":true}}
"#;
            assert_eq!(
                wait_for_completion(&mut ignored.as_slice().lines(), "active")
                    .await
                    .unwrap_err(),
                STOPPED,
            );
            for (success, error, expected) in [
                (false, "secret from server", FAILED),
                (true, "inconsistent result", FAILED),
                (false, "Login timed out", EXPIRED),
            ] {
                let message = json!({
                    "method":"account/login/completed",
                    "params":{"loginId":"active","success":success,"error":error}
                })
                .to_string();
                assert_eq!(
                    wait_for_completion(&mut message.as_bytes().lines(), "active")
                        .await
                        .unwrap_err(),
                    expected,
                );
            }
        });
    }

    #[test]
    fn cancellation_is_scoped_and_cannot_interrupt_commit() {
        let state = Arc::new(LoginState::default());
        let session = state.begin("first".into()).unwrap();
        assert!(!state.cancel("previous").unwrap());
        session.phase("saving").unwrap();
        assert!(!state.cancel("first").unwrap());
        drop(session);
        let next = state.begin("second".into()).unwrap();
        assert!(state.cancel("second").unwrap());
        assert!(next.phase("saving").is_err());
        drop(next);
        assert!(state.begin("third".into()).is_ok());
    }

    #[test]
    fn cancellation_releases_queued_operation() {
        tauri::async_runtime::block_on(async {
            let state = Arc::new(LoginState::default());
            let session = state.begin("queued".into()).unwrap();
            let lock = tokio::sync::RwLock::new(());
            let held = lock.write().await;
            state.cancel("queued").unwrap();
            assert!(session.wait(lock.write()).await.is_err());
            drop(held);
            assert!(lock.try_write().is_ok());
        });
    }
}
