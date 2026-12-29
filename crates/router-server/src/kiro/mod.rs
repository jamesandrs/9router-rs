//! Kiro provider (O2), clean-room behavior port.
//!
//! Verified firsthand 2026-12-29 against decolua/9router
//! (MIT) registry/oauth/models/usage/executor files and
//! diegosouzapw/OmniRoute (MIT) docs; Kiro itself is
//! proprietary AWS software — no vendor code, secrets, or
//! binaries are used. Auth: AWS SSO OIDC device flow
//! (Builder ID / IAM Identity Center), Kiro desktop social
//! (Google/GitHub PKCE), refresh-token import, API key.
//! Chat: `generateAssistantResponse` eventstream. Default
//! off: no connection = no catalog models, no routing; the
//! dashboard requires a ToS-risk acknowledgement first.

mod auth;
pub mod eventstream;
pub use auth::{
    api_key_connect, device_poll, device_start, has_active, import_refresh, social_authorize,
    social_exchange, social_poll,
};
pub(super) use auth::{ensure_fresh, load_credentials_for};

use router_providers::zen_catalog::ModelDef;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{AppState, now_ms};

const IDE_VERSION: &str = "1.4.154";
pub(super) const ISSUER_URL: &str = "https://identitycenter.amazonaws.com/ssoins-722374e8c3c8e6c6";
pub(super) const SOCIAL_REDIRECT: &str = "kiro://kiro.kiroAgent/authenticate-success";
const MAX_BODY: usize = 8 << 20;

/// Free-plan models (kiro.dev pricing, verified 2026-12-29:
/// 50 credits/month, Auto + Sonnet 4.5/4.0, Haiku 4.5,
/// open-weight DeepSeek/GLM/Qwen/MiniMax). Everything else
/// the listing returns is paid-plan (`paid=true`).
const FREE_MODELS: &[&str] = &[
    "auto",
    "claude-sonnet-4.5",
    "claude-sonnet-4.0",
    "claude-haiku-4.5",
    "deepseek-3.2",
    "glm-5",
    "qwen3-coder-next",
    "minimax-m2.5",
    "minimax-m2.1",
];

#[must_use]
pub fn is_free_model(id: &str) -> bool {
    let base = strip_variant(id).to_ascii_lowercase();
    FREE_MODELS.contains(&base.as_str())
}

/// Router-fiction suffixes stripped before upstream.
#[must_use]
pub fn strip_variant(id: &str) -> &str {
    for suffix in ["-thinking-agentic", "-thinking", "-agentic"] {
        if let Some(base) = id.strip_suffix(suffix) {
            return base;
        }
    }
    id
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KiroData {
    pub auth_method: String,
    pub region: String,
    pub profile_arn: String,
    pub client_id: String,
    pub client_secret: String,
}

impl KiroData {
    pub(super) fn parse(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_default()
    }
    pub(super) fn region(&self) -> &str {
        if self.region.is_empty() {
            "us-east-1"
        } else {
            &self.region
        }
    }
}

/// Upstream base override for local stub smoke only:
/// loopback http bases are honored, anything else ignored
/// (never a dashboard-steerable SSRF seam).
fn stub_base() -> Option<String> {
    let base = std::env::var("KIRO_UPSTREAM_BASE").ok()?;
    let rest = base.strip_prefix("http://")?;
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Some(base.trim_end_matches('/').to_string())
    } else {
        None
    }
}

pub(super) fn url(kind: &str, region: &str, path: &str) -> String {
    if let Some(base) = stub_base() {
        return format!("{base}/{kind}{path}");
    }
    match kind {
        "oidc" => format!("https://oidc.{region}.amazonaws.com{path}"),
        "desktop" => format!("https://prod.us-east-1.auth.desktop.kiro.dev{path}"),
        "codewhisperer" => format!("https://codewhisperer.{region}.amazonaws.com{path}"),
        "q" => format!("https://q.{region}.amazonaws.com{path}"),
        _ => format!("https://runtime.{region}.kiro.dev{path}"),
    }
}

pub(super) fn identity_headers(seed: &str, api: &str) -> Vec<(String, String)> {
    let machine = router_core::sha256::hex_digest(seed.as_bytes());
    let ua = format!(
        "aws-sdk-js/1.0.0 ua/2.1 os/windows#10.0.26200 lang/js \
         md/nodejs#22.21.1 api/{api}#1.0.0 m/N,E KiroIDE-{IDE_VERSION}-{machine}"
    );
    vec![
        ("user-agent".into(), ua),
        (
            "x-amz-user-agent".into(),
            format!("aws-sdk-js/1.0.0 KiroIDE-{IDE_VERSION}-{machine}"),
        ),
        ("x-amzn-kiro-agent-mode".into(), "vibe".into()),
        ("x-amzn-codewhisperer-optout".into(), "true".into()),
    ]
}

fn client() -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| "kiro client unavailable".to_string())
}

pub(super) async fn call(
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
) -> Result<(u16, Vec<u8>), String> {
    let http = client()?;
    let mut request = if method == "GET" {
        http.get(target)
    } else {
        http.post(target)
    };
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    if let Some(body) = body {
        request = request.body(body);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "kiro upstream request failed".to_string())?;
    let status = response.status().as_u16();
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BODY as u64)
    {
        return Err("kiro upstream response too large".into());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "kiro upstream read failed".to_string())?;
    if bytes.len() > MAX_BODY {
        return Err("kiro upstream response too large".into());
    }
    Ok((status, bytes.to_vec()))
}

pub(super) async fn call_json(
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let mut headers = headers.to_vec();
    headers.push(("content-type".into(), "application/json".into()));
    headers.push(("accept".into(), "application/json".into()));
    let payload = body.map(|value| value.to_string().into_bytes());
    let (status, bytes) = call(method, target, &headers, payload).await?;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

pub(super) fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn valid_region(region: &str) -> bool {
    !region.is_empty()
        && region.len() <= 32
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn region_or(region: &str) -> Result<String, (u16, String)> {
    let region = if region.trim().is_empty() {
        "us-east-1"
    } else {
        region.trim()
    };
    if valid_region(region) {
        Ok(region.to_string())
    } else {
        Err((400, "invalid region".into()))
    }
}

pub(super) async fn list_models(
    access: &str,
    region: &str,
    profile_arn: &str,
    api_key: bool,
) -> Result<Vec<ModelDef>, String> {
    let mut target = format!(
        "{}?origin=AI_EDITOR",
        url("q", region, "/ListAvailableModels")
    );
    if !api_key && !profile_arn.is_empty() {
        use std::fmt::Write as _;
        let _ = write!(target, "&profileArn={}", url_encode(profile_arn));
    }
    let mut headers = identity_headers(access, "codewhispererruntime");
    headers.push(("authorization".into(), format!("Bearer {access}")));
    if api_key {
        headers.push(("tokentype".into(), "API_KEY".into()));
    }
    let (status, body) = call_json("GET", &target, &headers, None).await?;
    if status >= 400 {
        return Err(format!("kiro ListAvailableModels failed ({status})"));
    }
    Ok(parse_models(&body))
}

/// Parse a `ListAvailableModels` payload into catalog models
/// (bare ids; free-plan truth + rate multiplier in name).
#[must_use]
pub fn parse_models(body: &Value) -> Vec<ModelDef> {
    let mut models = Vec::new();
    for entry in body
        .get("models")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let id = text(&entry, "modelId");
        if id.is_empty() {
            continue;
        }
        let multiplier = entry
            .get("rateMultiplier")
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        let mut name = text(&entry, "modelName");
        if name.is_empty() {
            name.clone_from(&id);
        }
        if (multiplier - 1.0).abs() > f64::EPSILON {
            name = format!("{name} ({multiplier}x)");
        }
        let context = entry
            .pointer("/tokenLimits/maxInputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        models.push(ModelDef {
            id: id.clone(),
            name,
            source: "kiro".into(),
            reasoning: id.contains("claude") || id.contains("deepseek"),
            context_window: context,
            max_tokens: 0,
            input: vec!["text".into(), "image".into()],
            paid: !is_free_model(&id),
            ..ModelDef::default()
        });
    }
    models
}

/// Static free-plan fallback before first sync (only served
/// when a connection exists; multipliers verified
/// 2026-12-29 from kiro.dev pricing).
#[must_use]
pub fn static_free_models() -> Vec<ModelDef> {
    [
        ("auto", "Auto", 1.0f64),
        ("claude-sonnet-4.5", "Claude Sonnet 4.5", 1.3),
        ("claude-haiku-4.5", "Claude Haiku 4.5", 0.4),
        ("deepseek-3.2", "DeepSeek 3.2", 0.25),
        ("glm-5", "GLM-5", 0.5),
        ("qwen3-coder-next", "Qwen3 Coder Next", 0.05),
        ("minimax-m2.5", "MiniMax M2.5", 0.25),
    ]
    .into_iter()
    .map(|(id, name, multiplier)| ModelDef {
        id: id.into(),
        name: if (multiplier - 1.0).abs() > f64::EPSILON {
            format!("{name} ({multiplier}x)")
        } else {
            name.into()
        },
        source: "kiro".into(),
        reasoning: id.contains("claude") || id.contains("deepseek"),
        input: vec!["text".into(), "image".into()],
        paid: false,
        ..ModelDef::default()
    })
    .collect()
}

/// Sync fetch: refreshed token + `ListAvailableModels`.
///
/// # Errors
/// Named sync failure (last-good list kept by caller).
/// Active Kiro connection ids, routing order.
#[must_use]
pub fn active_ids(state: &AppState) -> Vec<String> {
    state.providers.lock().map_or_else(
        |_| Vec::new(),
        |guard| {
            guard.as_ref().map_or_else(Vec::new, |store| {
                store.oauth_active_ids("kiro").unwrap_or_default()
            })
        },
    )
}

/// Credentials for the connection that owns `model`
/// (per-connection synced listing), else first active:
/// a paid-only model must not route to the free account.
pub fn load_credentials_for_model(
    state: &AppState,
    model: &str,
) -> Result<crate::providers::oauth::OAuthCredentials, String> {
    let bare = strip_variant(model)
        .strip_prefix("kr/")
        .unwrap_or_else(|| strip_variant(model));
    let ids = active_ids(state);
    let owner = state
        .model_sync
        .lock()
        .ok()
        .and_then(|store| store.connection_for_model("kiro", &ids, bare));
    load_credentials_for(state, owner.as_deref())
}

/// Fetch every active connection's listing separately:
/// plan-scoped, so sync unions them instead of letting the
/// first (possibly free) account define the catalog.
pub async fn fetch_models_all(state: &AppState) -> Vec<(String, Result<Vec<ModelDef>, String>)> {
    let mut out = Vec::new();
    for id in active_ids(state) {
        out.push((id.clone(), fetch_models_for(state, &id).await));
    }
    out
}

/// One named connection's listing (per-connection sync).
///
/// # Errors
/// Named sync failure for that connection only.
pub async fn fetch_models_for(state: &AppState, id: &str) -> Result<Vec<ModelDef>, String> {
    let creds = ensure_fresh(state, load_credentials_for(state, Some(id))?, false).await?;
    let data = KiroData::parse(&creds.data);
    let api_key = data.auth_method == "api-key";
    let models = list_models(&creds.access, data.region(), &data.profile_arn, api_key).await?;
    if models.is_empty() {
        return Err("kiro listing returned no models".into());
    }
    Ok(models)
}

/// Usage/quota (`getUsageLimits`) parsed to the dashboard
/// shape: credits used/limit, reset, plan title.
///
/// # Errors
/// Named failure; never a fabricated quota.
pub async fn usage(state: &AppState) -> Result<Value, String> {
    usage_for(state, None).await
}

/// Usage for one named connection (`GET
/// /api/usage/{connectionId}` quota card).
///
/// # Errors
/// Named failure; never a fabricated quota.
pub async fn usage_for(state: &AppState, id: Option<&str>) -> Result<Value, String> {
    let creds = ensure_fresh(state, load_credentials_for(state, id)?, false).await?;
    let data = KiroData::parse(&creds.data);
    let api_key = data.auth_method == "api-key";
    let target = format!(
        "{}?isEmailRequired=true&origin=AI_EDITOR&resourceType=AGENTIC_REQUEST",
        url("codewhisperer", data.region(), "/getUsageLimits")
    );
    let mut headers = identity_headers(&creds.access, "codewhispererruntime");
    headers.push(("authorization".into(), format!("Bearer {}", creds.access)));
    if api_key {
        headers.push(("tokentype".into(), "API_KEY".into()));
    }
    let (status, body) = call_json("GET", &target, &headers, None).await?;
    if status >= 400 {
        return Err(format!("kiro getUsageLimits failed ({status})"));
    }
    Ok(parse_usage(&body))
}

#[must_use]
pub fn parse_usage(body: &Value) -> Value {
    let breakdown = body
        .get("usageBreakdownList")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .cloned()
        .unwrap_or(Value::Null);
    let used = breakdown
        .get("currentUsageWithPrecision")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let limit = breakdown
        .get("usageLimitWithPrecision")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let plan = body
        .pointer("/subscriptionInfo/subscriptionTitle")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // nextDateReset is epoch seconds upstream; the quota
    // card parses resetAt as a date string.
    let reset_at = match body.get("nextDateReset") {
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|secs| crate::dashboard::api::format_rfc3339(secs * 1000)),
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    json!({
        "provider": "kiro",
        "plan": if plan.is_empty() { "Kiro" } else { plan },
        "used": used,
        "limit": limit,
        "unit": "credits",
        "resetAt": reset_at,
        // Quota-card shape (`GET /api/usage/{connectionId}`):
        // parseQuotaData('kiro') reads quotas map entries.
        "quotas": {
            "credits": {
                "displayName": "Credits",
                "used": used,
                "total": limit,
                "remaining": (limit - used).max(0.0),
                "remainingPercentage": if limit > 0.0 {
                    ((limit - used).max(0.0) / limit) * 100.0
                } else { 0.0 },
                "resetAt": reset_at,
            }
        },
    })
}

mod chat;
pub use chat::send_chat;

pub(crate) fn sha256_bytes(input: &[u8]) -> Vec<u8> {
    let hex = router_core::sha256::hex_digest(input);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0))
        .collect()
}

pub(crate) fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            u32::from(chunk[0]),
            u32::from(*chunk.get(1).unwrap_or(&0)),
            u32::from(*chunk.get(2).unwrap_or(&0)),
        ];
        let n = (b[0] << 16) | (b[1] << 8) | b[2];
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

pub(super) fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_truth_and_variants() {
        assert!(is_free_model("auto"));
        assert!(is_free_model("claude-sonnet-4.5-thinking"));
        assert!(is_free_model("qwen3-coder-next-agentic"));
        assert!(!is_free_model("claude-opus-4.5"));
        assert_eq!(
            strip_variant("claude-sonnet-4.5-thinking-agentic"),
            "claude-sonnet-4.5"
        );
        assert!(static_free_models().iter().all(|m| !m.paid));
    }

    #[test]
    fn models_and_usage_parse() {
        let body = json!({"models": [
            {"modelId": "auto", "modelName": "Auto", "rateMultiplier": 1.0,
             "tokenLimits": {"maxInputTokens": 200_000}},
            {"modelId": "claude-opus-4.5", "modelName": "Claude Opus 4.5",
             "rateMultiplier": 2.2}
        ]});
        let models = parse_models(&body);
        assert_eq!(models.len(), 2);
        assert!(!models[0].paid);
        assert!(models[1].paid);
        assert!(models[1].name.contains("2.2x"));
        let usage = parse_usage(&json!({
            "usageBreakdownList": [{"currentUsageWithPrecision": 12.5,
                "usageLimitWithPrecision": 50.0}],
            "nextDateReset": 1_767_225_600,
            "subscriptionInfo": {"subscriptionTitle": "Kiro Free"}
        }));
        assert_eq!(usage["used"], 12.5);
        assert_eq!(usage["limit"], 50.0);
        assert_eq!(usage["plan"], "Kiro Free");
        assert_eq!(usage["quotas"]["credits"]["used"], 12.5);
        assert_eq!(usage["quotas"]["credits"]["total"], 50.0);
        assert_eq!(usage["quotas"]["credits"]["remaining"], 37.5);
        assert_eq!(usage["quotas"]["credits"]["remainingPercentage"], 75.0);
        assert!(usage["quotas"]["credits"]["resetAt"].as_str().is_some());
    }

    #[test]
    fn callback_listener_captures_single_callback() {
        use std::io::{Read, Write};
        // Ephemeral port via pre-bind probe.
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap().to_string();
        drop(probe);
        super::auth::spawn_callback_listener_on_test(&addr);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut stream = std::net::TcpStream::connect(&addr).unwrap();
        write!(
            stream,
            "GET /oauth/callback?code=abc&state=xyz-test HTTP/1.1\r\nhost: localhost\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("200 OK"));
        assert_eq!(
            super::auth::take_captured_for_test("xyz-test").as_deref(),
            Some("abc")
        );
        // Port-in-use is named, not panic.
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held_addr = held.local_addr().unwrap().to_string();
        assert!(
            super::auth::spawn_callback_listener_on_test_err(&held_addr).contains("unavailable")
        );
    }
}
