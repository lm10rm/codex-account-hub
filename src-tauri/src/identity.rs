use crate::quota::Subscription;
use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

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

fn token_body(token: &str) -> Option<Value> {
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
    serde_json::from_slice::<Value>(&bytes).ok()
}

fn claims(token: &str) -> Option<Value> {
    let mut body = token_body(token)?;
    Some(body.get_mut("https://api.openai.com/auth")?.take())
}

// A hint for the local review step only. Never use it to establish identity.
pub(crate) fn preview_email(doc: &Value) -> Option<String> {
    let body = token_body(doc["tokens"]["id_token"].as_str()?)?;
    let email = body.get("email")?.as_str()?;
    let (name, domain) = email.split_once('@')?;
    if name.is_empty()
        || email.len() > 254
        || !domain.contains('.')
        || !domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || !name.chars().next()?.is_alphanumeric()
    {
        return None;
    }
    Some(crate::quota::redact_email(email))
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
    parse_with_subscription(bytes, None).map(|(identity, _)| identity)
}

fn user_id(claims: &Value) -> Option<String> {
    field(claims, "chatgpt_user_id").or_else(|| field(claims, "user_id"))
}

pub fn parse_with_subscription(
    bytes: &[u8],
    plan: Option<&str>,
) -> Result<(Identity, Option<Subscription>), String> {
    let doc: Value = serde_json::from_slice(bytes).map_err(|_| "当前 auth.json 不是有效 JSON")?;
    if doc
        .get("other_sessions")
        .is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
    {
        return Err("检测到官方多会话认证文件，已停止操作。请先在 Codex 中确认账号，管理器不会覆盖额外会话。".into());
    }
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
    let decoded = ["id_token", "access_token"]
        .map(|key| tokens.get(key).and_then(Value::as_str).and_then(claims));
    for claims in decoded.iter().flatten() {
        merge(&mut user, user_id(claims))?;
        merge(&mut workspace, field(claims, "chatgpt_account_id"))?;
    }
    let user = user.ok_or(INCOMPLETE)?;
    let workspace = workspace.ok_or(INCOMPLETE)?;
    let composite =
        serde_json::to_vec(&("chatgpt-v2", &user, &workspace)).map_err(|_| INCOMPLETE)?;
    let identity = Identity {
        key: digest(&composite),
        user,
        workspace,
        session: field(tokens, "login_owner_id"),
    };
    let subscription = plan.and_then(|p| subscription_for_plan(&decoded, p));
    Ok((identity, subscription))
}

pub(crate) fn timestamp(value: &Value) -> Option<u64> {
    let raw = value.as_str()?;
    if !matches!(raw.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    let seconds = OffsetDateTime::parse(raw, &Rfc3339).ok()?.unix_timestamp();
    (1..=253402300799)
        .contains(&seconds)
        .then_some(seconds as u64)
}

// All supplied identity fields already agree. The source of a date must itself
// identify both user and workspace, and agree with the account/read plan.
fn subscription_for_plan(decoded: &[Option<Value>], plan: &str) -> Option<Subscription> {
    if plan.eq_ignore_ascii_case("free") || plan.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let mut until = None;
    let mut checked_at = None;
    for claims in decoded.iter().flatten() {
        let token_plan = claims["chatgpt_plan_type"].as_str();
        if token_plan.is_some_and(|p| !p.eq_ignore_ascii_case(plan)) {
            return None;
        }
        let end = &claims["chatgpt_subscription_active_until"];
        if end.is_null() {
            continue;
        }
        token_plan?;
        user_id(claims)?;
        field(claims, "chatgpt_account_id")?;
        let seconds = timestamp(end)?;
        if until.replace(seconds).is_some_and(|old| old != seconds) {
            return None;
        }
        checked_at = checked_at.max(timestamp(&claims["chatgpt_subscription_last_checked"]));
    }
    Some(Subscription {
        until: until?,
        checked_at,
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
    use serde_json::json;

    #[test]
    fn refuses_to_import_or_replace_multi_session_documents() {
        let mut doc: Value = serde_json::from_slice(&fixture("user", "team", "login")).unwrap();
        doc["other_sessions"] = json!([]);
        assert!(parse(&serde_json::to_vec(&doc).unwrap()).is_ok());
        for extra in [json!([{"tokens":{}}]), json!({})] {
            doc["other_sessions"] = extra;
            assert!(parse(&serde_json::to_vec(&doc).unwrap()).is_err());
        }
    }

    #[test]
    fn only_parses_subscription_instants_with_explicit_offsets() {
        for date in [
            "2025-01-01T00:00:00Z",
            "2024-12-31T16:00:00.123456-08:00",
            "2025-01-01T08:00:00+08:00",
        ] {
            assert_eq!(timestamp(&json!(date)), Some(1735689600));
        }
        for date in [
            "2025-01-01",
            "2025-01-01T00:00:00",
            "2025-02-29T00:00:00Z",
            "2025-01-01T00:00:00+24:00",
            "2025-01-01T00:00:00Z suffix",
            "1969-01-01T00:00:00Z",
        ] {
            assert_eq!(timestamp(&json!(date)), None);
        }
    }

    #[test]
    fn omits_unbound_or_conflicting_subscription_claims() {
        let claims = json!({
            "chatgpt_account_id":"team", "chatgpt_user_id":"user", "chatgpt_plan_type":"plus",
            "chatgpt_subscription_active_until":"2025-01-01T00:00:00Z",
            "chatgpt_subscription_last_checked":"invalid",
            "exp": 1735689600, "resetsAt": 1735689600,
        });
        let decoded = [Some(claims.clone())];
        assert!(subscription_for_plan(&decoded, "pro").is_none());
        assert_eq!(
            subscription_for_plan(&decoded, "plus").unwrap().checked_at,
            None
        );
        for field in [
            "chatgpt_user_id",
            "chatgpt_account_id",
            "chatgpt_plan_type",
            "chatgpt_subscription_active_until",
        ] {
            let mut partial = claims.clone();
            partial[field] = Value::Null;
            assert!(subscription_for_plan(&[Some(partial)], "plus").is_none());
        }
        let mut other = claims.clone();
        other["chatgpt_subscription_active_until"] = json!("2025-02-01T00:00:00Z");
        assert!(subscription_for_plan(&[Some(claims), Some(other)], "plus").is_none());
    }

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
