use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSnapshot {
    #[serde(default)]
    pub account_id: String,
    pub account: Option<AccountInfo>,
    pub primary: Option<LimitWindow>,
    pub secondary: Option<LimitWindow>,
    pub rate_limit_reached_type: Option<String>,
    pub reset_credits_available: Option<u64>,
    #[serde(default)]
    pub reset_credits_skipped: bool,
    pub reset_credits_checked_at: Option<u64>,
    #[serde(default)]
    pub groups: Vec<LimitGroup>,
    pub ordinary_usage_allowed: Option<bool>,
    #[serde(default)]
    pub user_verified: bool,
    #[serde(default)]
    pub workspace_verified: bool,
    pub captured_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub account_type: Option<String>,
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_email: Option<String>,
    pub workspace_name: Option<String>,
    pub plan_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<Subscription>,
}

// Local subscription metadata in Unix seconds. Never used to authorize a switch.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub until: u64,
    pub checked_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub window_duration_mins: Option<u64>,
    pub resets_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitGroup {
    pub id: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub primary: Option<LimitWindow>,
    pub secondary: Option<LimitWindow>,
    pub reason: Option<String>,
    pub spend_control_reached: Option<bool>,
    pub has_credits: Option<bool>,
    pub unlimited: Option<bool>,
}

impl UsageSnapshot {
    pub fn validate(&self) -> Result<(), String> {
        // parse_group keeps only typed quota signals. An empty response or a
        // reset coupon by itself is not evidence of a usable quota response.
        if !self.groups.is_empty() || self.ordinary_usage_allowed.is_some() {
            Ok(())
        } else {
            Err("Codex 未返回可识别的额度窗口，已保留上次有效数据".into())
        }
    }
}

fn field<'a>(v: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    v.get(camel)
        .filter(|x| !x.is_null())
        .or_else(|| v.get(snake).filter(|x| !x.is_null()))
}

fn parse_group(raw: &Value, key: &str) -> Option<LimitGroup> {
    let v = field(raw, "rateLimits", "rate_limits").unwrap_or(raw);
    let meta = |keys: &[&str]| string(raw, keys).or_else(|| string(v, keys));
    let id = meta(&["limitId", "limit_id"]).unwrap_or_else(|| key.to_string());
    if id.is_empty() || id.len() > 160 || id.chars().any(char::is_control) {
        return None;
    }
    let result = LimitGroup {
        id,
        name: meta(&["limitName", "limit_name"]),
        model: meta(&[
            "normalModelSlug",
            "normal_model_slug",
            "modelSlug",
            "model_slug",
        ]),
        primary: parse_window(&v["primary"]),
        secondary: parse_window(&v["secondary"]),
        reason: meta(&["rateLimitReachedType", "rate_limit_reached_type"]),
        spend_control_reached: field(v, "spendControlReached", "spend_control_reached")
            .and_then(Value::as_bool),
        has_credits: field(&v["credits"], "hasCredits", "has_credits").and_then(Value::as_bool),
        unlimited: v["credits"]["unlimited"].as_bool(),
    };
    (result.primary.is_some()
        || result.secondary.is_some()
        || result.reason.is_some()
        || result.has_credits.is_some()
        || result.unlimited == Some(true)
        || result.spend_control_reached == Some(true))
    .then_some(result)
}

fn groups(usage: &Value) -> Vec<LimitGroup> {
    let legacy = field(usage, "rateLimits", "rate_limits").and_then(|v| parse_group(v, "codex"));
    let mut groups = Vec::new();
    if let Some(m) =
        field(usage, "rateLimitsByLimitId", "rate_limits_by_limit_id").and_then(Value::as_object)
    {
        for (key, raw) in m {
            if let Some(group) = parse_group(raw, key)
                && !groups.iter().any(|g: &LimitGroup| g.id == group.id)
            {
                groups.push(group);
            }
        }
    }
    if let Some(old) = legacy {
        if let Some(g) = groups.iter_mut().find(|g| g.id == old.id) {
            g.name = g.name.take().or(old.name);
            g.model = g.model.take().or(old.model);
            g.primary = g.primary.take().or(old.primary);
            g.secondary = g.secondary.take().or(old.secondary);
            g.reason = g.reason.take().or(old.reason);
            g.spend_control_reached = g.spend_control_reached.or(old.spend_control_reached);
            g.has_credits = g.has_credits.or(old.has_credits);
            g.unlimited = g.unlimited.or(old.unlimited);
        } else {
            groups.insert(0, old);
        }
    }
    if let Some(extra) =
        field(usage, "additionalRateLimits", "additional_rate_limits").and_then(Value::as_array)
    {
        for (i, raw) in extra.iter().enumerate() {
            let fallback = string(raw, &["modelSlug", "model_slug", "limitName", "limit_name"])
                .unwrap_or_else(|| format!("extra-{}", i + 1));
            if let Some(group) = parse_group(raw, &fallback)
                && !groups.iter().any(|g| g.id == group.id)
            {
                groups.push(group);
            }
        }
    }
    groups.sort_by_key(|g| g.id != "codex");
    groups
}

// Called after all supplied identity fields have been checked against local credentials.
pub fn to_snapshot(account_result: &Value, usage_result: &Value) -> UsageSnapshot {
    let account = account_result
        .get("account")
        .filter(|v| v.is_object())
        .map(|value| {
            let email = string(value, &["email"]);
            AccountInfo {
                account_type: string(value, &["type"]),
                email: email.as_deref().map(redact_email),
                display_email: email.filter(|s| {
                    !s.chars().any(char::is_whitespace)
                        && s.split_once('@').is_some_and(|(name, domain)| {
                            !name.is_empty() && !domain.is_empty() && !domain.contains('@')
                        })
                }),
                workspace_name: string(value, &["workspaceName", "workspace_name"]),
                plan_type: string(value, &["planType", "plan_type"]),
                subscription: None,
            }
        });
    let reported = |camel: &str, snake: &str| {
        [account_result, &account_result["account"], usage_result]
            .iter()
            .any(|v| field(v, camel, snake).is_some_and(Value::is_string))
    };
    let groups = groups(usage_result);
    let ordinary = groups.iter().find(|g| g.id == "codex");
    UsageSnapshot {
        account_id: String::new(),
        account,
        primary: ordinary.and_then(|g| g.primary.clone()),
        secondary: ordinary.and_then(|g| g.secondary.clone()),
        rate_limit_reached_type: ordinary.and_then(|g| g.reason.clone()),
        groups,
        ordinary_usage_allowed: field(
            usage_result,
            "ordinaryUsageAllowed",
            "ordinary_usage_allowed",
        )
        .and_then(Value::as_bool),
        user_verified: reported("userId", "user_id"),
        workspace_verified: reported("accountId", "account_id"),
        reset_credits_skipped: false,
        reset_credits_checked_at: None,
        reset_credits_available: field(
            usage_result,
            "rateLimitResetCredits",
            "rate_limit_reset_credits",
        )
        .and_then(|value| number_u64(value, &["availableCount", "available_count"])),
        captured_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    }
}

fn parse_window(value: &Value) -> Option<LimitWindow> {
    if value.is_null() {
        return None;
    }
    let used = number_f64(value, &["usedPercent", "used_percent"])
        .filter(|n| n.is_finite() && *n >= 0.0)?;
    Some(LimitWindow {
        used_percent: Some(used),
        remaining_percent: Some((100.0 - used).max(0.0)),
        window_duration_mins: number_u64(value, &["windowDurationMins", "window_duration_mins"]),
        resets_at: number_u64(value, &["resetsAt", "resets_at"])
            .filter(|t| (1..=253402300799).contains(t)),
    })
}

fn string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .map(ToOwned::to_owned)
}

fn number_f64(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| value.get(key).and_then(Value::as_f64))
}

fn number_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| value.get(key).and_then(Value::as_u64))
}

pub(crate) fn redact_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".to_string();
    };
    let first = local.chars().next().unwrap_or('*');
    format!("{first}***@{domain}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_protocol_sample_maps_each_group_once() {
        let sample: Value =
            serde_json::from_str(include_str!("../../test/fixtures/usage-multi.json")).unwrap();
        let s = to_snapshot(&Value::Null, &sample);
        s.validate().unwrap();
        assert_eq!(s.groups.len(), 2);
        assert_eq!(
            s.groups[1].secondary.as_ref().unwrap().remaining_percent,
            Some(11.0)
        );
        assert_eq!(s.reset_credits_available, Some(1));
    }

    #[test]
    fn multi_group_view_reuses_default_and_keeps_model_and_identity_status() {
        let a = json!({"account":{"workspaceName":"Work","type":"chatgpt"},"userId":"user-secret"});
        let u = json!({"accountId":"org-secret","ordinaryUsageAllowed":false,
        "rateLimits":{"limitId":"codex","primary":{"usedPercent":25}},
        "rateLimitsByLimitId":{
            "alias":{"normalModelSlug":"test-model","limitName":"model group","secondary":{"usedPercent":100},"rateLimitReachedType":"rate_limit_reached"},
            "codex":{"limitId":"codex","primary":{"usedPercent":30}}
        }});
        let snap = to_snapshot(&a, &u);
        snap.validate().unwrap();
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.groups[0].id, "codex");
        assert_eq!(snap.groups[1].model.as_deref(), Some("test-model"));
        assert_eq!(
            snap.groups[1].secondary.as_ref().unwrap().remaining_percent,
            Some(0.0)
        );
        assert_eq!(snap.groups[1].reason.as_deref(), Some("rate_limit_reached"));
        assert!(snap.user_verified && snap.workspace_verified);
        assert_eq!(snap.ordinary_usage_allowed, Some(false));
        assert!(!serde_json::to_string(&snap).unwrap().contains("-secret"));
        assert_eq!(snap.primary.unwrap().remaining_percent, Some(70.0));
        assert_eq!(
            snap.account.unwrap().workspace_name.as_deref(),
            Some("Work")
        );
    }

    #[test]
    fn handles_map_only_legacy_aliases_and_missing_windows() {
        let s = to_snapshot(
            &Value::Null,
            &json!({
                "rate_limits_by_limit_id":{"only":{"secondary":{"used_percent":0,"resets_at":u64::MAX}}},
                "additionalRateLimits":[{"modelSlug":"example","rateLimits":{"primary":{"usedPercent":99}}}]
            }),
        );
        s.validate().unwrap();
        assert_eq!(s.groups.len(), 2);
        assert!(s.primary.is_none());
        assert!(s.secondary.is_none());
        assert_eq!(s.groups[0].secondary.as_ref().unwrap().resets_at, None);
        assert_eq!(s.groups[1].model.as_deref(), Some("example"));
        assert!(!s.workspace_verified && !s.user_verified);
        assert!(s.ordinary_usage_allowed.is_none());
    }

    #[test]
    fn no_window_signals_never_invent_an_ordinary_percentage() {
        for value in [
            json!({"ordinaryUsageAllowed":false}),
            json!({"rateLimits":{"spendControlReached":true}}),
            json!({"rateLimits":{"credits":{"hasCredits":true}}}),
            json!({"rateLimits":{"credits":{"unlimited":true}}}),
            json!({"rateLimitsByLimitId":{"model":{"primary":{"usedPercent":95},"rateLimitReachedType":"rate_limit_reached"}}}),
        ] {
            let snapshot = to_snapshot(&Value::Null, &value);
            snapshot.validate().unwrap();
            assert!(snapshot.primary.is_none() && snapshot.secondary.is_none());
            assert!(snapshot.rate_limit_reached_type.is_none());
        }
    }

    #[test]
    fn rejects_empty_or_corrupted_payloads_without_creating_zero_quota() {
        for value in [
            json!({}),
            json!({"rateLimitResetCredits":{"availableCount":2}}),
            json!({"rateLimits":{"credits":{"hasCredits":"true"}}}),
            json!({"rateLimits":{"primary":{"usedPercent":-1}}}),
            json!({"rateLimitsByLimitId":{"x":{"secondary":{"usedPercent":"10"}}}}),
        ] {
            assert!(to_snapshot(&Value::Null, &value).validate().is_err());
        }
    }
}
