//! `WorkBuddy` lane, ported from 9router-go
//! (`providers/workbuddy.go`,
//! `handlers/oauth/{workbuddy,device_start,device_poll}.go`,
//! `proxy/oauth/workbuddy.go`,
//! `proxy/executor/{provider_workbuddy,workbuddy_*}.go`,
//! dashboard catalog / usage) with the JS 9router
//! token-refresh shape where Go is generic or absent.
//! `CodeBuddy` CN/Intl are not offered: only `WorkBuddy`
//! (`wb/`) exists, and stored `CodeBuddy` refs heal as
//! dead on load (sync prune), never dial.
//!
//! Named gaps: no daily check-in exists for `WorkBuddy`
//! in either reference (searched), so none is invented;
//! chat is buffered (forced upstream stream folded /
//! re-emitted), no live commit.

pub(crate) mod auth;
pub(crate) mod chat;
pub(crate) mod quota;
pub(crate) mod wb_history;
pub(crate) mod wb_schema;
pub(crate) mod workbuddy;

use serde_json::Value;

use crate::state::AppState;

pub(crate) const PROVIDERS: [&str; 1] = ["workbuddy"];

/// The lane's wire identity. `base` is the gateway
/// origin; every route (`/v2/chat/completions`,
/// `/v2/plugin/auth/*`, `/v3/config`) derives from it.
#[derive(Clone, Copy)]
pub(crate) struct Spec {
    pub provider: &'static str,
    pub prefix: &'static str,
    pub name: &'static str,
    pub base: &'static str,
    /// Device-flow `platform` tag + plugin-auth UA/domain.
    pub platform: &'static str,
    pub auth_ua: &'static str,
    pub domain: &'static str,
}

pub(crate) fn spec(provider: &str) -> Option<Spec> {
    (provider == "workbuddy").then_some(Spec {
        provider: "workbuddy",
        prefix: "wb",
        name: "WorkBuddy",
        base: "https://www.workbuddy.ai",
        platform: "CLI",
        auth_ua: "WorkBuddy/5.5.6",
        domain: "www.workbuddy.ai",
    })
}

pub(crate) fn is_provider(provider: &str) -> bool {
    PROVIDERS.contains(&provider)
}

/// Catalog prefix (`wb/`).
pub(crate) fn prefix(provider: &str) -> &'static str {
    spec(provider).map_or("", |spec| spec.prefix)
}

pub(crate) fn has_active(state: &AppState, provider: &str) -> bool {
    is_provider(provider) && !crate::checkin::active_accounts(state, &[provider]).is_empty()
}

/// Loopback stub override for local smoke/tests only
/// (Qoder/Kiro pattern): never a dashboard-steerable
/// SSRF seam.
pub(crate) fn stub_base() -> Option<String> {
    let base = std::env::var("BUDDY_UPSTREAM_BASE").ok()?;
    let rest = base.strip_prefix("http://")?;
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Some(base.trim_end_matches('/').to_string())
    } else {
        None
    }
}

/// Gateway origin for the lane, stub-aware.
pub(crate) fn base_url(spec: &Spec) -> String {
    stub_base().unwrap_or_else(|| spec.base.to_string())
}

pub(crate) fn client_timeout(secs: u64) -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(secs))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())
}

/// First non-empty string field among `keys`.
pub(crate) fn text(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| {
            v.get(*k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Envelope `code` as an integer (number or numeric string).
pub(crate) fn code_of(v: &Value) -> i64 {
    v.get("code").map_or(0, |code| {
        code.as_i64()
            .or_else(|| code.as_f64().and_then(|f| f.to_string().parse().ok()))
            .or_else(|| code.as_str().and_then(|s| s.trim().parse().ok()))
            .unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_workbuddy_lane_exists() {
        assert_eq!(prefix("workbuddy"), "wb");
        assert!(spec("workbuddy").is_some());
        for removed in [
            "codebuddy-cn",
            "codebuddy-intl",
            "cbcn",
            "cbai",
            "workbuddy-cn",
        ] {
            assert!(spec(removed).is_none(), "{removed} must not resolve");
            assert!(!is_provider(removed), "{removed}");
            assert_eq!(prefix(removed), "");
        }
    }
}
