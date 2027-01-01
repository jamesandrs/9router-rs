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
    client_with_port(None)
}

/// Inference-only Warp variant: `Some(port)` dials
/// through the loopback `SOCKS5h` front (custom-lane
/// shape: `.no_proxy()` first, then explicit proxy).
/// Auth/sync/usage/refresh callers stay direct
/// (`None`); a loopback stub base skips the proxy.
fn client_with_port(warp_port: Option<u16>) -> Result<wreq::Client, String> {
    client_with_port_timeout(warp_port, Some(120))
}

/// Streaming inference: no total timeout (producer
/// idle/total govern; 120s cut long generations).
fn stream_client_with_port(warp_port: Option<u16>) -> Result<wreq::Client, String> {
    client_with_port_timeout(warp_port, None)
}

fn client_with_port_timeout(
    warp_port: Option<u16>,
    total_secs: Option<u64>,
) -> Result<wreq::Client, String> {
    let warp_port = if stub_base().is_some() {
        None
    } else {
        warp_port
    };
    let mut builder = wreq::Client::builder();
    if let Some(secs) = total_secs {
        builder = builder.timeout(std::time::Duration::from_secs(secs));
    }
    let mut builder = builder
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy();
    if let Some(port) = warp_port {
        let proxy = wreq::Proxy::all(format!("socks5h://127.0.0.1:{port}"))
            .map_err(|_| "kiro warp proxy build failed".to_string())?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|_| "kiro client unavailable".to_string())
}

/// Pre-response connect failure redials the identical
/// request (direct lane; Warp rotates egress above).
async fn send_with_connect_retry(
    request: wreq::RequestBuilder,
    warp_port: Option<u16>,
    disable_fallback: bool,
) -> Result<wreq::Response, String> {
    use crate::forward::stream::{
        connect_retries, connect_retry_delay, is_connect_failure, transport_label,
    };
    let mut request = request;
    let mut attempt = 0usize;
    loop {
        let retry = request.try_clone();
        match request.send().await {
            Ok(response) => return Ok(response),
            Err(e)
                if warp_port.is_none()
                    && is_connect_failure(&e)
                    && attempt < connect_retries(disable_fallback) =>
            {
                let Some(next) = retry else {
                    return Err(format!(
                        "kiro upstream request failed ({})",
                        transport_label(&e)
                    ));
                };
                tracing::warn!(
                    attempt,
                    kind = transport_label(&e),
                    "kiro connect failed; redialing"
                );
                tokio::time::sleep(connect_retry_delay(attempt)).await;
                attempt += 1;
                request = next;
            }
            Err(e) => {
                return Err(format!(
                    "kiro upstream request failed ({})",
                    transport_label(&e)
                ));
            }
        }
    }
}

pub(super) async fn call(
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
) -> Result<(u16, Vec<u8>), String> {
    let (status, bytes, _) = call_with_port(method, target, headers, body, None, false).await?;
    Ok((status, bytes))
}

/// [`call`] through an optional Warp SOCKS port
/// (inference POST only), also surfacing Retry-After
/// so a terminal 429 can preserve it verbatim.
pub(super) async fn call_with_port(
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    warp_port: Option<u16>,
    disable_fallback: bool,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    let http = match warp_port {
        Some(port) => client_with_port(Some(port))?,
        None => client()?,
    };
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
    let response = send_with_connect_retry(request, warp_port, disable_fallback).await?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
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
    Ok((status, bytes.to_vec(), retry_after))
}

/// Streaming variant of [`call_with_port`]: returns
/// the response body as a chunk stream (caller peeks
/// / drains; error bodies drain bounded there).
pub(super) async fn stream_call_with_port(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    warp_port: Option<u16>,
    disable_fallback: bool,
) -> Result<(u16, crate::forward::stream::ChunkStream, Option<u64>), String> {
    let http = stream_client_with_port(warp_port)?;
    let mut request = http.post(target);
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    let response = send_with_connect_retry(request.body(body), warp_port, disable_fallback).await?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    Ok((
        status,
        crate::forward::stream::wreq_chunk_stream(response),
        retry_after,
    ))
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
            reasoning: id.contains("claude")
                || id.contains("deepseek")
                || id.starts_with("glm-5")
                || id.starts_with("minimax-m2")
                || id == "auto",
            context_window: context,
            max_tokens: entry
                .pointer("/tokenLimits/maxOutputTokens")
                .and_then(Value::as_i64)
                .unwrap_or(0),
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
        reasoning: id.contains("claude")
            || id.contains("deepseek")
            || id.starts_with("glm-5")
            || id.starts_with("minimax-m2")
            || id == "auto",
        // Static caps until first sync replaces them with
        // tokenLimits truth (Claude 200k ctx / 64k out).
        context_window: if id.contains("claude") || id == "auto" {
            200_000
        } else {
            0
        },
        max_tokens: if id.contains("claude") { 64_000 } else { 0 },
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

/// Chat credential candidates for `model`, try order:
/// synced-listing owners first (routing order), then
/// every other active account. Disabled accounts never
/// appear (`oauth_active_ids`); 401/403/429 on one
/// account fails over to the next instead of terminally
/// failing while another signed-in account has quota.
#[must_use]
pub fn credential_ids_for_model(state: &AppState, model: &str) -> Vec<String> {
    let bare = strip_variant(model)
        .strip_prefix("kr/")
        .unwrap_or_else(|| strip_variant(model));
    let ids = active_ids(state);
    let owners = state.model_sync.lock().map_or_else(
        |_| Vec::new(),
        |store| store.connections_for_model("kiro", &ids, bare),
    );
    let mut out: Vec<String> = Vec::new();
    for id in owners.iter().chain(ids.iter()) {
        if ids.contains(id) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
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
type UsageAttempt = (&'static str, String, Vec<(String, String)>, Option<Value>);

async fn discover_and_persist_profile(
    state: &AppState,
    creds: &crate::providers::oauth::OAuthCredentials,
    data: &mut KiroData,
) {
    let stored_region = data.region().to_string();
    for region in ["us-east-1", "eu-central-1", stored_region.as_str()] {
        let arn = auth::resolve_profile(&creds.access, region, &creds.access).await;
        if !arn.is_empty() {
            data.profile_arn = arn;
            break;
        }
    }
    if !data.profile_arn.is_empty() {
        let data_json = serde_json::to_string(data).unwrap_or_default();
        if let Ok(mut guard) = state.providers.lock()
            && let Some(store) = guard.as_mut()
        {
            let _ = store.oauth_update_data(&creds.id, &data_json, now_ms());
        }
    }
}

fn runtime_region(data: &KiroData) -> String {
    arn_region(&data.profile_arn)
        .filter(|r| valid_region(r))
        .unwrap_or_else(|| {
            if matches!(data.region(), "us-east-1" | "eu-central-1") {
                data.region().to_string()
            } else {
                "us-east-1".to_string()
            }
        })
}

pub async fn usage_for(state: &AppState, id: Option<&str>) -> Result<Value, String> {
    let creds = ensure_fresh(state, load_credentials_for(state, id)?, false).await?;
    let mut data = KiroData::parse(&creds.data);
    let api_key = data.auth_method == "api-key";
    // Social/IdC connections may lack a persisted profileArn;
    // GetUsageLimits without it 400/403s (Harry device).
    // Discover across Q profile regions and persist.
    if data.profile_arn.is_empty() && !api_key {
        discover_and_persist_profile(state, &creds, &mut data).await;
    }
    // Runtime region = profileArn region (OmniRoute
    // kiroRegion), else stored profile region.
    let runtime_region = runtime_region(&data);
    let mut headers = identity_headers(&creds.access, "codewhispererruntime");
    headers.push(("authorization".into(), format!("Bearer {}", creds.access)));
    if api_key {
        headers.push(("tokentype".into(), "API_KEY".into()));
    }
    let mut payload = json!({ "origin": "AI_EDITOR", "resourceType": "AGENTIC_REQUEST" });
    if !data.profile_arn.is_empty() {
        payload["profileArn"] = json!(data.profile_arn);
    }
    // OmniRoute attempt order: POST JSON-RPC on runtime
    // host, GET codewhisperer.us-east-1, GET q.{region}
    // with profileArn. First success wins; errors bounded.
    let runtime_host = if runtime_region == "us-east-1" {
        url("codewhisperer", "us-east-1", "")
    } else {
        url("q", &runtime_region, "")
    };
    let mut post_headers = headers.clone();
    post_headers.push((
        "x-amz-target".into(),
        "AmazonCodeWhispererService.GetUsageLimits".into(),
    ));
    let profile_q = if data.profile_arn.is_empty() {
        String::new()
    } else {
        format!("&profileArn={}", url_encode(&data.profile_arn))
    };
    let attempts: Vec<UsageAttempt> = vec![
        (
            "codewhisperer-post",
            runtime_host,
            post_headers,
            Some(payload),
        ),
        (
            "codewhisperer-get",
            format!(
                "{}?isEmailRequired=true&origin=AI_EDITOR&resourceType=AGENTIC_REQUEST",
                url("codewhisperer", "us-east-1", "/getUsageLimits")
            ),
            headers.clone(),
            None,
        ),
        (
            "q-get",
            format!(
                "{}?origin=AI_EDITOR&resourceType=AGENTIC_REQUEST{profile_q}",
                url("q", &runtime_region, "/getUsageLimits")
            ),
            headers,
            None,
        ),
    ];
    let mut errors: Vec<String> = Vec::new();
    for (name, target, attempt_headers, body) in attempts {
        let method = if body.is_some() { "POST" } else { "GET" };
        // JSON-RPC POST needs amz-json content type, not
        // call_json's application/json.
        let result = if body.is_some() {
            let mut h = attempt_headers.clone();
            h.push(("content-type".into(), "application/x-amz-json-1.0".into()));
            h.push(("accept".into(), "application/json".into()));
            call(
                method,
                &target,
                &h,
                body.as_ref().map(|v| v.to_string().into_bytes()),
            )
            .await
            .map(|(status, bytes)| {
                (
                    status,
                    serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                )
            })
        } else {
            call_json(method, &target, &attempt_headers, None).await
        };
        match result {
            Ok((status, body)) if status < 400 => {
                if creds.email.is_empty() && !api_key {
                    auth::backfill_email(state, &creds, &data.profile_arn, &body).await;
                }
                return Ok(parse_usage(&body));
            }
            Ok((status, body)) => errors.push(format!("{name}: {}", usage_error(status, &body))),
            Err(error) => errors.push(format!("{name}: {error}")),
        }
    }
    Err(format!("kiro getUsageLimits failed: {}", errors.join("; ")))
}

fn arn_region(arn: &str) -> Option<String> {
    let mut parts = arn.split(':');
    // arn:aws:codewhisperer:{region}:...
    let region = parts.nth(3)?;
    (!region.is_empty()).then(|| region.to_string())
}

/// Bounded upstream error: status + AWS __type/message.
fn usage_error(status: u16, body: &Value) -> String {
    let clip = |v: &str| v.chars().take(200).collect::<String>();
    let kind = clip(&text(body, "__type"));
    let message = clip(&text(body, "message"));
    let message = if message.is_empty() {
        clip(&text(body, "Message"))
    } else {
        message
    };
    let detail = match (kind.is_empty(), message.is_empty()) {
        (false, false) => format!(": {kind}: {message}"),
        (false, true) => format!(": {kind}"),
        (true, false) => format!(": {message}"),
        (true, true) => String::new(),
    };
    format!("({status}){detail}")
}

fn usage_reset_at(body: &Value) -> Option<String> {
    match body.get("nextDateReset").or_else(|| body.get("resetDate")) {
        Some(Value::Number(n)) => n.as_i64().map(|secs| {
            // Epoch seconds upstream; accept millis too.
            let ms = if secs < 1_000_000_000_000 {
                secs * 1000
            } else {
                secs
            };
            crate::dashboard::api::format_rfc3339(ms)
        }),
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

#[must_use]
pub fn parse_usage(body: &Value) -> Value {
    let plan = body
        .pointer("/subscriptionInfo/subscriptionTitle")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reset_at = usage_reset_at(body);
    let mut quotas = serde_json::Map::new();
    let mut first_used = 0.0;
    let mut first_limit = 0.0;
    for breakdown in body
        .get("usageBreakdownList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let used = breakdown
            .get("currentUsageWithPrecision")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let limit = breakdown
            .get("usageLimitWithPrecision")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if quotas.is_empty() {
            first_used = used;
            first_limit = limit;
        }
        let resource = text(&breakdown, "resourceType").to_ascii_lowercase();
        let key = if resource.is_empty() {
            "credits".to_string()
        } else {
            resource
        };
        quotas.insert(
            key,
            json!({
                "displayName": "Credits",
                "used": used,
                "total": limit,
                "remaining": (limit - used).max(0.0),
                "remainingPercentage": if limit > 0.0 {
                    ((limit - used).max(0.0) / limit) * 100.0
                } else { 0.0 },
                "resetAt": reset_at,
            }),
        );
        if let Some(trial) = breakdown.get("freeTrialInfo").filter(|v| v.is_object()) {
            let t_used = trial
                .get("currentUsageWithPrecision")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let t_limit = trial
                .get("usageLimitWithPrecision")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            quotas.insert(
                "credits_freetrial".into(),
                json!({
                    "displayName": "Credits (free trial)",
                    "used": t_used, "total": t_limit,
                    "remaining": (t_limit - t_used).max(0.0),
                    "remainingPercentage": if t_limit > 0.0 {
                        ((t_limit - t_used).max(0.0) / t_limit) * 100.0
                    } else { 0.0 },
                    "resetAt": reset_at,
                }),
            );
        }
    }
    let email = auth::email_from_value(body);
    let mut out = json!({
        "provider": "kiro",
        "plan": if plan.is_empty() { "Kiro" } else { plan },
        "used": first_used,
        "limit": first_limit,
        "unit": "credits",
        "resetAt": reset_at,
        "quotas": quotas,
    });
    if !email.is_empty() {
        out["email"] = json!(email);
    }
    if out["quotas"]
        .as_object()
        .is_some_and(serde_json::Map::is_empty)
    {
        out["message"] = json!(
            "Kiro connected, but the account returned no usage \
             breakdown; per-resource quota is not exposed for \
             this account (not zero usage)"
        );
    }
    out
}

mod chat;
mod schema;
pub use chat::{send_chat, send_chat_live};

#[cfg(test)]
pub(crate) fn chat_transform_for_test(model_id: &str) -> chat::KiroStreamTransform {
    chat::KiroStreamTransform::new(model_id)
}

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
    fn warp_client_builder_with_and_without_port() {
        assert!(client_with_port(None).is_ok());
        assert!(client_with_port(Some(10_880)).is_ok());
        assert!(client().is_ok());
    }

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
        // isEmailRequired usage shape carries the account
        // email; token/social shapes put it top-level.
        let with_email = parse_usage(&json!({
            "usageBreakdownList": [],
            "userInfo": { "email": "harry@example.com", "userId": "u1" }
        }));
        assert_eq!(with_email["email"], "harry@example.com");
        assert_eq!(
            auth::email_from_value(&json!({ "email": "a@b.c" })),
            "a@b.c"
        );
        assert_eq!(auth::email_from_value(&json!({ "email": "nope" })), "");
        assert_eq!(auth::email_from_value(&Value::Null), "");
        assert_eq!(usage["quotas"]["credits"]["used"], 12.5);
        assert_eq!(usage["quotas"]["credits"]["total"], 50.0);
        assert_eq!(usage["quotas"]["credits"]["remaining"], 37.5);
        assert_eq!(usage["quotas"]["credits"]["remainingPercentage"], 75.0);
        assert!(usage["quotas"]["credits"]["resetAt"].as_str().is_some());
        let typed = parse_usage(&json!({
            "usageBreakdownList": [{"resourceType": "AGENTIC_REQUEST",
                "currentUsageWithPrecision": 3.0,
                "usageLimitWithPrecision": 50.0,
                "freeTrialInfo": {"currentUsageWithPrecision": 1.0,
                    "usageLimitWithPrecision": 10.0}}]
        }));
        assert_eq!(typed["quotas"]["agentic_request"]["used"], 3.0);
        assert_eq!(typed["quotas"]["credits_freetrial"]["total"], 10.0);
        let empty = parse_usage(&json!({ "usageBreakdownList": [] }));
        assert!(empty["message"].as_str().unwrap().contains("no usage"));
        assert_eq!(
            arn_region("arn:aws:codewhisperer:eu-central-1:123:profile/X").as_deref(),
            Some("eu-central-1")
        );
        let err = usage_error(
            400,
            &json!({
            "__type": "ValidationException", "message": "Invalid ARN" }),
        );
        assert!(err.contains("(400)"), "{err}");
        assert!(err.contains("Invalid ARN"), "{err}");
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
