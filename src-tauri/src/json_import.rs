//! Restore user-selected, single-session Codex backups. Stage an encrypted
//! snapshot, not a path. Confirmation can never reread a changed source.
use crate::{
    OperationState, UsageCache, UsageQueryError, UsageSnapshot, app_server, compatibility,
    diagnostics::History, identity, recovery, runtime, vault,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

#[cfg(all(test, windows))]
mod tests;
#[cfg(windows)]
mod windows;
const MAX_FILES: usize = 20;
const MAX_BYTES: usize = 1024 * 1024;
const TOO_MANY: &str = "每次最多选择 20 个文件，请分批导入";
const TOO_BIG: &str = "单份备份不能超过 1 MB";
const EXPIRED: &str = "预览已失效，请重新选择文件或粘贴";
const INVALID: &str = "需要完整的 Codex 单账号 ChatGPT 认证 JSON";
const PENDING: &str = "有未完成的认证操作，请先检查并恢复";
const READ_ERROR: &str = "无法核对本机账号，请刷新后再试";
const TEMP_ERROR: &str = "无法准备独立验证目录，请检查权限";
const KEEP_EXISTING: &str = "已保存其他授权，如需更新请使用重新授权";

enum Input {
    Files(Vec<PathBuf>),
    Text(Vec<u8>),
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Picker,
    Paste,
    Drop,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
enum Status {
    Ready,
    Duplicate,
    Current,
    Conflict,
    Invalid,
    Failed,
    Imported,
}
#[derive(Serialize)]
struct Row {
    source: String,
    email: Option<String>,
    status: Status,
    message: &'static str,
}
#[derive(Serialize)]
pub struct Preview {
    revision: u32,
    rows: Vec<Row>,
}

type SealedRows = Vec<Option<Vec<u8>>>;

#[derive(Default)]
struct Review {
    request_id: String,
    revision: u32,
    sealed: SealedRows,
    dropped: Option<Vec<PathBuf>>,
    expires: Option<Instant>,
}
#[derive(Default)]
pub struct Imports(Mutex<Option<Review>>);

impl Imports {
    fn access<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Review) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut active = self.0.lock().map_err(|_| EXPIRED)?;
        let review = active
            .as_mut()
            .filter(|r| r.request_id == id)
            .ok_or(EXPIRED)?;
        if review.expires.is_some_and(|end| Instant::now() >= end) {
            review.sealed.clear();
        }
        f(review)
    }

    fn load(&self, id: &str, revision: u32, index: usize) -> Result<Vec<u8>, String> {
        self.access(id, |r| {
            if r.revision != revision {
                return Err(EXPIRED.into());
            }
            let encrypted = r
                .sealed
                .get(index)
                .and_then(Option::as_ref)
                .ok_or(EXPIRED)?;
            // Expire idle previews, not a batch that is actively making progress.
            r.expires = Some(Instant::now() + Duration::from_secs(600));
            vault::unprotect(encrypted).map_err(|_| EXPIRED.into())
        })
    }
}

#[tauri::command]
pub fn begin_json_import(
    state: tauri::State<'_, Imports>,
    request_id: String,
) -> Result<(), String> {
    if request_id.is_empty() || request_id.len() > 80 {
        return Err(EXPIRED.into());
    }
    *state.0.lock().map_err(|_| EXPIRED)? = Some(Review {
        request_id,
        ..Default::default()
    });
    Ok(())
}

#[tauri::command]
pub fn close_json_import(state: tauri::State<'_, Imports>, request_id: String) {
    if let Ok(mut active) = state.0.lock() {
        active.take_if(|r| r.request_id == request_id);
    }
}

// Accept paths only from the native drop event. No frontend command accepts a file path.
pub fn dropped(app: &tauri::AppHandle, paths: &[PathBuf]) {
    let Some(state) = app.try_state::<Imports>() else {
        return;
    };
    let Ok(mut active) = state.0.lock() else {
        return;
    };
    if let Some(review) = active.as_mut() {
        review.dropped = Some(paths.iter().take(MAX_FILES + 1).cloned().collect());
        let request = review.request_id.clone();
        drop(active);
        let _ = app.emit_to("main", "json-import-drop", request);
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, &'static str> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err("请选择 .json 文件");
    }
    #[cfg(windows)]
    let file = windows::open(path)?;
    #[cfg(not(windows))]
    let file = std::fs::File::open(path).map_err(|_| "无法打开文件")?;
    let mut bytes = vec![];
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取失败，请检查文件权限")?;
    Ok(bytes)
}

fn parse(bytes: &[u8]) -> Result<(Vec<u8>, String, Option<String>), &'static str> {
    if bytes.len() > MAX_BYTES {
        return Err(TOO_BIG);
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let doc: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "JSON 格式错误，请检查内容是否完整")?;
    if doc
        .get("other_sessions")
        .is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
    {
        return Err("暂不支持含多个登录会话的文件");
    }
    let auth = serde_json::to_vec(&doc).map_err(|_| INVALID)?;
    let id = identity::parse(&auth).map_err(|_| INVALID)?;
    Ok((auth, id.key, identity::preview_email(&doc)))
}

fn existing(
    dir: &Path,
    home: &str,
    key: &str,
    auth: &[u8],
) -> Result<Option<(Status, &'static str)>, String> {
    let access = compatibility::inspect(home);
    if access.reason.is_some() {
        return Err(READ_ERROR.into());
    }
    if access.current.as_deref() == Some(key) {
        return Ok(Some((
            Status::Current,
            "当前登录，请使用「导入当前账号」或「重新授权」",
        )));
    }
    if vault::list_accounts(dir)
        .map_err(|_| READ_ERROR)?
        .iter()
        .any(|row| row.id == key)
    {
        return Ok(Some(
            if vault::load_saved_auth(dir, key).is_ok_and(|saved| vault::same_tokens(&saved, auth))
            {
                (Status::Duplicate, "已保存相同授权")
            } else {
                (Status::Conflict, KEEP_EXISTING)
            },
        ));
    }
    Ok(None)
}

fn stage(input: Input, dir: &Path, home: &str) -> Result<(Vec<Row>, SealedRows), String> {
    let sources = match input {
        Input::Files(paths) => {
            if paths.is_empty() || paths.len() > MAX_FILES {
                return Err(TOO_MANY.into());
            }
            paths
                .into_iter()
                .enumerate()
                .map(|(i, path)| {
                    let name = path
                        .file_name()
                        .and_then(|v| v.to_str())
                        .filter(|v| {
                            v.chars().count() <= 64
                                && !v.contains('@')
                                && v.chars()
                                    .all(|c| c.is_alphanumeric() || " ._-()".contains(c))
                        })
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("文件 {}", i + 1));
                    (name, read_file(&path))
                })
                .collect::<Vec<_>>()
        }
        Input::Text(bytes) => vec![("剪贴板文本".into(), Ok(bytes))],
    };
    let mut seen = HashMap::<String, usize>::new();
    let mut rows: Vec<Row> = vec![];
    let mut sealed: SealedRows = vec![];
    for (source, data) in sources {
        let mut row = Row {
            source,
            email: None,
            status: Status::Invalid,
            message: INVALID,
        };
        let mut payload = None;
        match data.and_then(|bytes| parse(&bytes)) {
            Err(reason) => row.message = reason,
            Ok((auth, key, email)) => {
                row.email = email;
                (row.status, row.message) = if let Some(result) = existing(dir, home, &key, &auth)?
                {
                    result
                } else if let Some(&first) = seen.get(&key) {
                    if sealed[first]
                        .as_ref()
                        .and_then(|value| vault::unprotect(value).ok())
                        .is_some_and(|previous| vault::same_tokens(&previous, &auth))
                    {
                        (Status::Duplicate, "本批次内重复")
                    } else {
                        // Different grants for the same account: never silently choose by file order.
                        sealed[first] = None;
                        let reason = "本批次同一账号有多份不同授权，请单独选择";
                        rows[first].status = Status::Conflict;
                        rows[first].message = reason;
                        (Status::Conflict, reason)
                    }
                } else {
                    seen.insert(key, rows.len());
                    payload = Some(vault::protect(&auth).map_err(|_| "无法保护预览数据")?);
                    (Status::Ready, "待在线验证")
                };
            }
        }
        rows.push(row);
        sealed.push(payload);
    }
    Ok((rows, sealed))
}

#[tauri::command(async)]
pub fn preview_json_import(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Imports>,
    request_id: String,
    source: Source,
) -> Result<Option<Preview>, String> {
    state.access(&request_id, |_| Ok(()))?;
    #[cfg(windows)]
    let owner = window.hwnd().map_err(|_| "无法访问导入窗口")?.0;
    let input = match source {
        Source::Drop => {
            Input::Files(state.access(&request_id, |r| r.dropped.take().ok_or(EXPIRED.into()))?)
        }
        #[cfg(windows)]
        Source::Picker => match windows::choose(owner)? {
            Some(pick) => pick,
            None => return Ok(None),
        },
        #[cfg(windows)]
        Source::Paste => windows::paste(owner)?,
        #[cfg(not(windows))]
        _ => return Err("仅支持 Windows 导入".into()),
    };
    let dir = window.path().app_data_dir().map_err(|_| READ_ERROR)?;
    let home = runtime::codex_home().map_err(|_| READ_ERROR)?;
    let (rows, sealed) = stage(input, &dir, &home)?;
    state.access(&request_id, |r| {
        r.revision += 1;
        r.sealed = sealed;
        r.expires = Some(Instant::now() + Duration::from_secs(600));
        Ok(Some(Preview {
            revision: r.revision,
            rows,
        }))
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    status: Status,
    message: &'static str,
    retryable: bool,
    needs_recovery: bool,
    usage: Option<Box<UsageSnapshot>>,
}

impl Outcome {
    fn new(status: Status, message: &'static str) -> Self {
        Self {
            status,
            message,
            retryable: false,
            needs_recovery: false,
            usage: None,
        }
    }
    fn failed(message: &'static str) -> Self {
        Self::new(Status::Failed, message)
    }
    fn verification(error: String) -> Self {
        let error = UsageQueryError::from(error);
        let (message, retryable) = match error.code {
            "authentication_required" => ("授权无效，请改用官方网页登录", false),
            "account_changed" => ("验证期间账号发生变化，已停止保存", false),
            "incompatible" => ("当前 Codex 版本或登录格式不兼容", false),
            "rate_limited" => ("请求过于频繁，请稍后重试", true),
            "service" => ("服务暂不可用，请稍后重试", true),
            "network" | "timeout" => ("网络异常或超时，请稍后重试", true),
            _ => ("未能完成在线验证，请稍后重试", true),
        };
        Self {
            retryable,
            ..Self::failed(message)
        }
    }
}

// Recheck both before starting the isolated CLI and under the commit lock.
// The selected source and the live auth file are never written by this flow.
fn check_new(dir: &Path, home: &str, key: &str, auth: &[u8]) -> Result<(), Outcome> {
    recovery::ensure_no_pending(dir).map_err(|_| Outcome {
        needs_recovery: true,
        ..Outcome::failed(PENDING)
    })?;
    if let Some((status, message)) =
        existing(dir, home, key, auth).map_err(|_| Outcome::failed(READ_ERROR))?
    {
        return Err(Outcome::new(status, message));
    }
    Ok(())
}

async fn install<F, Fut>(
    dir: &Path,
    home: &str,
    auth: &[u8],
    label: Option<String>,
    verify: F,
) -> Outcome
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<UsageSnapshot, String>>,
{
    let Ok(before) = identity::parse(auth) else {
        return Outcome::failed(INVALID);
    };
    if let Err(skip) = check_new(dir, home, &before.key, auth) {
        return skip;
    }
    let Ok(isolated) = crate::create_login_home(dir) else {
        return Outcome::failed(TEMP_ERROR);
    };
    let operation = async {
        let path = isolated
            .to_str()
            .ok_or_else(|| Outcome::failed(TEMP_ERROR))?;
        vault::replace_auth_file(&isolated.join("auth.json"), auth)
            .map_err(|_| Outcome::failed(TEMP_ERROR))?;
        let usage = verify(path.to_owned())
            .await
            .map_err(Outcome::verification)?;
        recovery::ensure_idle(&isolated).map_err(|_| Outcome::failed(PENDING))?;
        let _lock = compatibility::commit_lock(home).map_err(|_| Outcome::failed(READ_ERROR))?;
        let after = vault::read_optional_auth(path)
            .ok()
            .flatten()
            .ok_or_else(|| Outcome::failed(INVALID))?;
        let account = usage
            .account
            .clone()
            .ok_or_else(|| Outcome::failed(INVALID))?;
        if usage.account_id != before.key || identity::parse(&after).ok().as_ref() != Some(&before)
        {
            return Err(Outcome::failed("验证结果与预览身份不一致，已停止保存"));
        }
        check_new(dir, home, &before.key, &after)?;
        vault::import_new_backup(dir, &after, account, label)
            .map_err(|_| Outcome::failed("加密保存失败，请检查本机账号和目录权限"))?;
        Ok(usage)
    }
    .await;
    let mut outcome = match operation {
        Ok(usage) => Outcome {
            usage: Some(Box::new(usage)),
            ..Outcome::new(Status::Imported, "已导入")
        },
        Err(problem) => problem,
    };
    if recovery::cleanup_login(&isolated).await.is_err() {
        outcome.needs_recovery = true;
        outcome.retryable = false;
        outcome.message = if outcome.usage.is_some() {
            "已导入，临时文件待恢复"
        } else {
            "临时文件待恢复，请先检查并恢复"
        };
    }
    outcome
}

#[tauri::command]
pub async fn confirm_json_import(
    app: tauri::AppHandle,
    request_id: String,
    revision: u32,
    index: usize,
    label: Option<String>,
    operation: tauri::State<'_, OperationState>,
    state: tauri::State<'_, Imports>,
) -> Result<Outcome, String> {
    let _guard = operation.gate.write().await;
    let dir = app.path().app_data_dir().map_err(|_| READ_ERROR)?;
    let runtime = crate::discover_runtime()
        .await
        .map_err(|_| "无法使用 Codex，请检查安装后重试")?;
    let auth = state.load(&request_id, revision, index)?;
    let outcome = install(&dir, &runtime.codex_home, &auth, label, |path| async move {
        app_server::query_usage_owned(&runtime.codex_path, &path, true, false).await
    })
    .await;
    if !outcome.retryable {
        let _ = state.access(&request_id, |r| {
            if r.revision == revision
                && let Some(item) = r.sealed.get_mut(index)
            {
                *item = None;
            }
            Ok(())
        });
    }
    let history = app.state::<History>();
    if let Some(usage) = outcome.usage.as_deref() {
        let _ = app
            .state::<UsageCache>()
            .store(&dir, usage.account_id.clone(), usage.clone())
            .await;
        history.query(&usage.account_id, "JSON 导入", None, None);
    } else {
        history.event(None, "JSON 导入", outcome.message);
    }
    Ok(outcome)
}
