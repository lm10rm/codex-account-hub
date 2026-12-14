use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const UNKNOWN: &str = "当前认证方式或格式无法安全识别，已停止自动写入";
const INCOMPLETE: &str = "无法确认用户与工作区，请使用官方登录重新授权";

// Metadata from local credentials is a consistency check, never proof of authorization.
// Never serialize this object or pass identifiers, token claims, or session IDs to the UI.
#[derive(PartialEq, Eq)]
pub struct Identity {
    pub key: String,
    pub workspace: String,
    pub user: String,
    pub session: Option<String>,
}

fn field(value: &Value, name: &str) -> Option<String> {
    value
        .get(name)?
        .as_str()
        .filter(|s| !s.is_empty() && s.trim() == *s)
        .map(str::to_owned)
}

fn claims(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    parts.next()?;
    let data = parts.next()?;
    parts.next()?;
    if parts.next().is_some() || data.len() > 256 * 1024 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(data)
        .or_else(|_| URL_SAFE.decode(data))
        .ok()?;
    let mut body = serde_json::from_slice::<Value>(&bytes).ok()?;
    Some(body.get_mut("https://api.openai.com/auth")?.take())
}

fn merge(dst: &mut Option<String>, value: Option<String>) -> Result<(), String> {
    if let Some(value) = value {
        if dst.as_ref().is_some_and(|old| old != &value) {
            return Err("认证文件中用户或工作区不一致，已停止操作".into());
        }
        *dst = Some(value);
    }
    Ok(())
}

pub fn parse(bytes: &[u8]) -> Result<Identity, String> {
    let doc: Value = serde_json::from_slice(bytes).map_err(|_| "当前 auth.json 不是有效 JSON")?;
    if !matches!(doc.get("auth_mode"), None | Some(Value::Null))
        && doc.get("auth_mode").and_then(Value::as_str) != Some("chatgpt")
        || [
            "OPENAI_API_KEY",
            "agent_identity",
            "personal_access_token",
            "bedrock_api_key",
            "bedrock_access_keys",
        ]
        .iter()
        .any(|k| doc.get(*k).is_some_and(|v| !v.is_null()))
    {
        return Err(UNKNOWN.into());
    }
    let tokens = doc.get("tokens").ok_or(UNKNOWN)?;
    if field(tokens, "access_token").is_none() {
        return Err(UNKNOWN.into());
    }
    let mut workspace = field(tokens, "account_id");
    let mut user = None;
    for key in ["id_token", "access_token"] {
        if let Some(claims) = tokens.get(key).and_then(Value::as_str).and_then(claims) {
            merge(
                &mut user,
                field(&claims, "chatgpt_user_id").or_else(|| field(&claims, "user_id")),
            )?;
            merge(&mut workspace, field(&claims, "chatgpt_account_id"))?;
        }
    }
    let user = user.ok_or(INCOMPLETE)?;
    let workspace = workspace.ok_or(INCOMPLETE)?;
    let composite =
        serde_json::to_vec(&("chatgpt-v2", &user, &workspace)).map_err(|_| INCOMPLETE)?;
    Ok(Identity {
        key: digest(&composite),
        user,
        workspace,
        session: field(tokens, "login_owner_id"),
    })
}

// Only used to bind a v1 encrypted file to its existing index entry during migration.
pub fn legacy_key(bytes: &[u8]) -> Option<String> {
    let doc: Value = serde_json::from_slice(bytes).ok()?;
    let tokens = doc.get("tokens")?;
    let old = field(tokens, "account_id").or_else(|| field(tokens, "id_token"))?;
    Some(digest(old.as_bytes()))
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))[..24].to_string()
}

#[cfg(test)]
pub fn fixture(user: &str, workspace: &str, login: &str) -> Vec<u8> {
    let payload = serde_json::json!({"https://api.openai.com/auth": {
        "chatgpt_user_id":user, "chatgpt_account_id":workspace
    }});
    let id = format!("test.{}.test", URL_SAFE_NO_PAD.encode(payload.to_string()));
    serde_json::to_vec(&serde_json::json!({"auth_mode":"chatgpt","tokens":{
        "id_token":id,"account_id":workspace,"access_token":"test","login_owner_id":login
    }}))
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_users_and_workspaces_have_distinct_keys_but_relogin_is_stable() {
        let a = parse(&fixture("user", "team", "a")).unwrap();
        let b = parse(&fixture("user", "team", "b")).unwrap();
        assert_eq!(a.key, b.key);
        assert!(a != b);
        assert_ne!(a.key, parse(&fixture("other", "team", "c")).unwrap().key);
        assert_ne!(a.key, parse(&fixture("user", "personal", "d")).unwrap().key);
    }

    #[test]
    fn rejects_missing_or_mismatched_identity_or_foreign_auth_mode() {
        assert!(parse(br#"{"tokens":{"account_id":"w","access_token":"x"}}"#).is_err());
        let mut doc: Value = serde_json::from_slice(&fixture("user", "org", "a")).unwrap();
        doc["tokens"]["account_id"] = "foreign".into();
        assert!(parse(&serde_json::to_vec(&doc).unwrap()).is_err());
        doc["tokens"]["account_id"] = "org".into();
        doc["auth_mode"] = "other".into();
        assert!(parse(&serde_json::to_vec(&doc).unwrap()).is_err());
    }
}
