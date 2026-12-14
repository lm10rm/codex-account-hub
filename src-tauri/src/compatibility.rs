use crate::{identity, recovery, vault};
use serde::Serialize;
use std::{fs, path::Path, time::Duration};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Access {
    pub mode: &'static str,
    pub reason: Option<String>,
    pub current: Option<String>,
}

impl Access {
    pub fn require_write(self) -> Result<(), String> {
        if let Some(reason) = self.reason {
            Err(reason)
        } else {
            Ok(())
        }
    }
}

fn blocked(mode: &'static str, msg: &str) -> Access {
    Access {
        mode,
        current: None,
        reason: Some(format!("只读模式：{msg}")),
    }
}

fn load(path: &Path) -> Result<toml::Table, String> {
    recovery::checked_path(path)?;
    match fs::read_to_string(path) {
        Ok(raw) => raw
            .parse()
            .map_err(|_| "无法解析 Codex 配置，请检查 TOML 格式".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(_) => Err("无法读取 Codex 配置，请检查访问权限".into()),
    }
}

fn check_table(t: &toml::Table) -> Option<Access> {
    if let Some(store) = t.get("cli_auth_credentials_store") {
        let mode = match store.as_str() {
            Some("file") => "file",
            Some("keyring") => "keyring",
            Some("auto") => "auto",
            Some("ephemeral") => "ephemeral",
            _ => "unknown",
        };
        if mode != "file" {
            return Some(blocked(
                mode,
                "无法确认文件是唯一凭据来源。仅支持 file 模式，请在官方客户端管理登录。",
            ));
        }
    }
    if t.contains_key("forced_chatgpt_workspace_id")
        || t.contains_key("forced_chatgpt_workspace_ids")
        || t.contains_key("config_server")
        || t.get("forced_login_method")
            .is_some_and(|v| v.as_str() != Some("chatgpt"))
        || t.contains_key("chatgpt_base_url")
    {
        return Some(blocked(
            "managed",
            "检测到登录、工作区或服务地址限制，请使用官方客户端。",
        ));
    }
    if let Some(auth) = t.get("auth").and_then(toml::Value::as_table)
        && let Some(issue) = check_table(auth)
    {
        return Some(issue);
    }
    if let Some(profiles) = t.get("profiles").and_then(toml::Value::as_table) {
        for profile in profiles.values().filter_map(toml::Value::as_table) {
            if let Some(issue) = check_table(profile) {
                return Some(issue);
            }
        }
    }
    None
}

fn inspect_inner(home: &str) -> Result<Access, String> {
    let root = Path::new(home);
    recovery::checked_path(root)?;
    #[cfg(windows)]
    if let Some(program_data) = std::env::var_os("ProgramData") {
        let dir = Path::new(&program_data).join("OpenAI").join("Codex");
        for name in ["requirements.toml", "managed_config.toml", "config.toml"] {
            if let Some(issue) = check_table(&load(&dir.join(name))?) {
                return Ok(issue);
            }
        }
    }
    if let Some(issue) = check_table(&load(&root.join("config.toml"))?) {
        return Ok(issue);
    }
    let Some(bytes) = vault::read_optional_auth(home)? else {
        return Ok(Access {
            mode: "missing",
            current: None,
            reason: None,
        });
    };
    if serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
        return Ok(Access {
            mode: "damaged",
            current: None,
            reason: None,
        });
    }
    Ok(match identity::parse(&bytes) {
        Ok(id) => Access {
            mode: "file",
            current: Some(id.key),
            reason: None,
        },
        Err(reason) => blocked("unsupported", &reason),
    })
}

pub fn inspect(home: &str) -> Access {
    inspect_inner(home).unwrap_or_else(|e| blocked("unreadable", &e))
}

pub fn writable(home: &str) -> Result<(), String> {
    inspect(home).require_write()
}

// Coordinate with Codex file-store commits. Never hold this lock across RPC or browser login.
pub fn commit_lock(home: &str) -> Result<fs::File, String> {
    let path = Path::new(home).join("auth.json.lock");
    recovery::checked_path(&path)?;
    fs::create_dir_all(home).map_err(|_| "无法创建认证目录")?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| "无法打开认证提交锁")?;
    #[cfg(windows)]
    crate::auth_file::check_links(&file)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(30))
            }
            Err(_) => return Err("认证文件正由其他进程更新，请稍后重试".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn non_file_unknown_and_restricted_modes_block_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_str().unwrap();
        for (text, mode) in [
            ("cli_auth_credentials_store='keyring'", "keyring"),
            ("cli_auth_credentials_store='auto'", "auto"),
            ("cli_auth_credentials_store='ephemeral'", "ephemeral"),
            ("cli_auth_credentials_store='future'", "unknown"),
            ("forced_chatgpt_workspace_id='org'", "managed"),
            ("[auth]\nforced_chatgpt_workspace_id='org'", "managed"),
            (
                "[profiles.test]\ncli_auth_credentials_store='keyring'",
                "keyring",
            ),
            ("[bad", "unreadable"),
        ] {
            fs::write(tmp.path().join("config.toml"), text).unwrap();
            let access = inspect(home);
            assert_eq!(access.mode, mode);
            assert!(access.require_write().is_err());
        }
        fs::write(
            tmp.path().join("config.toml"),
            "cli_auth_credentials_store='file'",
        )
        .unwrap();
        assert_eq!(inspect(home).mode, "missing");
        fs::write(tmp.path().join("auth.json"), br#"{"auth_mode":"apiKey"}"#).unwrap();
        assert!(writable(home).is_err());
        fs::write(
            tmp.path().join("auth.json"),
            identity::fixture("u", "w", "s"),
        )
        .unwrap();
        assert_eq!(inspect(home).mode, "file");
    }

    #[test]
    fn storage_lock_serializes_with_external_handle() {
        let tmp = tempfile::tempdir().unwrap();
        let first = commit_lock(tmp.path().to_str().unwrap()).unwrap();
        let other = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(tmp.path().join("auth.json.lock"))
            .unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(first);
        other.try_lock().unwrap();
    }
}
