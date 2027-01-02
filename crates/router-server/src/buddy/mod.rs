//! `WorkBuddy` + `CodeBuddy` CN/Global lanes, ported from
//! 9router-go (`providers/workbuddy.go`,
//! `handlers/oauth/{workbuddy,device_start,device_poll}.go`,
//! `proxy/oauth/workbuddy.go`, `proxy/executor/{codebuddy,
//! provider_workbuddy,workbuddy_*}.go`, dashboard catalog /
//! usage) with the JS 9router token-refresh + usage shapes
//! where Go is generic or absent. Three separate products:
//! own hosts, accounts and catalogues — credentials never
//! cross between them (strict provider isolation).
//!
//! Named gaps: `CodeBuddy` CN anti-ban telemetry
//! (`/v2/report` + `Galileo`, Go `codebuddy_telemetry*.go`)
//! is deferred, not ported; no daily check-in exists for
//! any of the three in either reference (searched), so
//! none is invented; chat is buffered (forced upstream
//! stream folded / re-emitted), no live commit.

pub(crate) mod auth;
pub(crate) mod chat;
pub(crate) mod quota;
pub(crate) mod wb_history;
pub(crate) mod wb_schema;
pub(crate) mod workbuddy;

use serde_json::Value;

use crate::state::AppState;

pub(crate) const PROVIDERS: [&str; 3] = ["workbuddy", "codebuddy-cn", "codebuddy-intl"];

/// One lane's wire identity. `base` is the gateway origin;
/// every route (`/v2/chat/completions`,
/// `/v2/plugin/auth/*`, billing) derives from it.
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
    Some(match provider {
        "workbuddy" => Spec {
            provider: "workbuddy",
            prefix: "wb",
            name: "WorkBuddy",
            base: "https://www.workbuddy.ai",
            platform: "CLI",
            auth_ua: "WorkBuddy/5.5.6",
            domain: "www.workbuddy.ai",
        },
        "codebuddy-cn" => Spec {
            provider: "codebuddy-cn",
            prefix: "cbcn",
            name: "CodeBuddy CN",
            base: "https://copilot.tencent.com",
            platform: "CLI",
            auth_ua: "CLI/2.63.2 CodeBuddy/2.63.2",
            domain: "copilot.tencent.com",
        },
        "codebuddy-intl" => Spec {
            provider: "codebuddy-intl",
            prefix: "cbai",
            name: "CodeBuddy Intl",
            base: "https://www.codebuddy.ai",
            platform: "ide",
            auth_ua: "IDE/2.63.2 CodeBuddy/2.63.2",
            domain: "www.codebuddy.ai",
        },
        _ => return None,
    })
}

pub(crate) fn is_provider(provider: &str) -> bool {
    PROVIDERS.contains(&provider)
}

/// Catalog prefix per lane (`wb/` `cbcn/` `cbai/`).
pub(crate) fn prefix(provider: &str) -> &'static str {
    spec(provider).map_or("", |spec| spec.prefix)
}

pub(crate) fn has_active(state: &AppState, provider: &str) -> bool {
    !crate::checkin::active_accounts(state, &[provider]).is_empty()
}

/// `CodeBuddy` static catalogues (Go `registry_models.go`
/// `codebuddy-cn` 14 / `codebuddy-intl` 15; the JS CN
/// registry lists 11 — Go wins per audit). `WorkBuddy` has
/// no static list: its roster is per-account `/v3/config`.
pub(crate) const CODEBUDDY_CN_MODELS: [&str; 14] = [
    "glm-5.2",
    "glm-5.1",
    "glm-5v-turbo",
    "minimax-m3",
    "kimi-k2.7",
    "kimi-k2.6",
    "hy3",
    "hy4-preview",
    "glm-5.3",
    "glm-5.3-flash",
    "kimi-k3-1",
    "kimi-k2.8-preview",
    "deepseek-v4-pro",
    "deepseek-v4.1-flash",
];

pub(crate) const CODEBUDDY_INTL_MODELS: [&str; 15] = [
    "glm-5.2",
    "glm-5.1",
    "glm-5.0",
    "glm-5.0-turbo",
    "glm-5v-turbo",
    "glm-4.7",
    "minimax-m3",
    "minimax-m2.7",
    "kimi-k2.7",
    "kimi-k2.6",
    "kimi-k2.5",
    "hy3-preview",
    "deepseek-v4-pro",
    "deepseek-v4.1-flash",
    "deepseek-v3-2-volc",
];

/// Static catalogue rows for a `CodeBuddy` lane (empty for
/// `WorkBuddy`, whose list only sync can know).
pub(crate) fn static_models(provider: &str) -> Vec<crate::ModelDef> {
    let Some(spec) = spec(provider) else {
        return Vec::new();
    };
    let ids: &[&str] = match provider {
        "codebuddy-cn" => &CODEBUDDY_CN_MODELS,
        "codebuddy-intl" => &CODEBUDDY_INTL_MODELS,
        _ => &[],
    };
    ids.iter()
        .map(|id| crate::ModelDef {
            id: format!("{}/{id}", spec.prefix),
            name: (*id).to_string(),
            source: provider.to_string(),
            reasoning: true,
            input: vec!["text".into()],
            supports_tools: Some(true),
            paid: true,
            ..Default::default()
        })
        .collect()
}

/// Loopback stub override for local smoke/tests only
/// (Qoder/Kiro pattern): never a dashboard-steerable
/// SSRF seam. One base serves all three lanes in tests;
/// the path still carries the lane's own routes.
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

/// Gateway origin for a lane, stub-aware.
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
    fn specs_and_static_catalogs() {
        assert_eq!(prefix("workbuddy"), "wb");
        assert_eq!(prefix("codebuddy-cn"), "cbcn");
        assert_eq!(prefix("codebuddy-intl"), "cbai");
        assert!(spec("workbuddy-cn").is_none(), "no WorkBuddy CN lane");
        let cn = static_models("codebuddy-cn");
        assert_eq!(cn.len(), 14);
        assert_eq!(cn[0].id, "cbcn/glm-5.2");
        assert!(cn.iter().all(|m| m.source == "codebuddy-cn"));
        let intl = static_models("codebuddy-intl");
        assert_eq!(intl.len(), 15);
        assert_eq!(intl[14].id, "cbai/deepseek-v3-2-volc");
        assert_eq!(static_models("workbuddy").len(), 0);
    }
}
