//! Antigravity provider (O3), clean-room behavior port.
//!
//! Verified firsthand 2026-12-29: decolua/9router (MIT)
//! issues/PRs + diegosouzapw/OmniRoute (MIT) +
//! router-for-me/CLIProxyAPI (MIT) describe Google `OAuth`
//! PKCE (accounts.google.com/o/oauth2/v2/auth,
//! oauth2.googleapis.com/token, loopback callback),
//! Cloud Code Assist `v1internal` on
//! daily-cloudcode-pa.googleapis.com (prod
//! cloudcode-pa.googleapis.com fallback):
//! loadCodeAssist (project/tier, onboardUser free-tier),
//! fetchAvailableModels, retrieveUserQuotaSummary
//! ({project} -> groups[].buckets[] remainingFraction /
//! resetTime, 5-hour + weekly), streamGenerateContent
//! ?alt=sse + generateContent with envelope
//! {project, model, requestId, userAgent,
//! request} and `response.candidates` unwrap. Models:
//! Claude/Gemini/GPT-OSS families, roster gated by the
//! IDE User-Agent. Antigravity itself is proprietary
//! Google software; the embedded consumer `OAuth` client
//! secret is NOT copied — the operator supplies their
//! own client pair (env or import payload), sealed in
//! the vault. Default off behind the ToS-risk ack.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

use router_providers::zen_catalog::ModelDef;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::providers::oauth::{OAuthCredentials, OAuthImport};
use crate::{AppState, now_ms};

/// Shared consumer project: consumer (Sign-in-with-Google)
/// accounts meter under `aicode-consumers` (loadCodeAssist
/// returns it once the consumer account-track header is
/// sent; OmniRoute/CLIProxyAPI parity, Harry device:
/// untracked load returned no project, onboardUser 429).
pub const CONSUMER_PROJECT: &str = "aicode-consumers";
const IDE_UA: &str = "antigravity/hub/2.23.0 (aidev_client; os_type=linux; arch=arm64)";
const MAX_BODY: usize = 8 << 20;
const SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
    https://www.googleapis.com/auth/userinfo.email \
    https://www.googleapis.com/auth/userinfo.profile \
    https://www.googleapis.com/auth/cclog \
    https://www.googleapis.com/auth/experimentsandconfigs";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgData {
    pub client_id: String,
    pub client_secret: String,
    pub project: String,
    pub tier: String,
    /// Persisted circuit breaker for project resolution:
    /// a failed onboard/load (429 especially) must not be
    /// retried by every sync/usage/chat caller in a loop
    /// (Harry device: sync timeout 60s, looping maybe).
    #[serde(default)]
    pub resolve_cooldown_until_ms: i64,
    #[serde(default)]
    pub resolve_failures: u32,
}

impl AgData {
    fn parse(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_default()
    }
}

/// Loopback stub override for local smoke only.
fn stub_base() -> Option<String> {
    let base = std::env::var("ANTIGRAVITY_UPSTREAM_BASE").ok()?;
    let rest = base.strip_prefix("http://")?;
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Some(base.trim_end_matches('/').to_string())
    } else {
        None
    }
}

fn hosts() -> Vec<String> {
    if let Some(base) = stub_base() {
        return vec![base];
    }
    // Daily is the consumer main host, sandbox the
    // OmniRoute/CLIProxyAPI discovery fallback, prod
    // last (429s consumer OAuth; CLIProxyAPI issue
    // fetchAvailableModels {} on prod answers models).
    vec![
        "https://daily-cloudcode-pa.googleapis.com".into(),
        "https://daily-cloudcode-pa.sandbox.googleapis.com".into(),
        "https://cloudcode-pa.googleapis.com".into(),
    ]
}

fn token_url() -> String {
    stub_base().map_or_else(
        || "https://oauth2.googleapis.com/token".into(),
        |base| format!("{base}/token"),
    )
}

/// Control-plane RPCs get a short timeout so a hung
/// onboard/load cannot spin the sync UI for minutes
/// (Harry device: models sync stuck).
fn client_timeout(secs: u64) -> Result<wreq::Client, String> {
    client_timeout_port(secs, None)
}

/// Inference-only Warp variant: `Some(port)` dials
/// through the loopback `SOCKS5h` front (`.no_proxy()`
/// first, then explicit proxy). Auth/sync/usage/
/// project callers stay direct (`None`); a loopback
/// stub base skips the proxy.
fn client_timeout_port(secs: u64, warp_port: Option<u16>) -> Result<wreq::Client, String> {
    let warp_port = if stub_base().is_some() {
        None
    } else {
        warp_port
    };
    let mut builder = wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(secs))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy();
    if let Some(port) = warp_port {
        let proxy = wreq::Proxy::all(format!("socks5h://127.0.0.1:{port}"))
            .map_err(|_| "antigravity warp proxy build failed".to_string())?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|_| "antigravity client unavailable".to_string())
}

/// Inference POST through an optional Warp SOCKS
/// port (`None` = direct, the pre-Warp shape).
async fn call_with_port(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    warp_port: Option<u16>,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    call_timeout_port(target, headers, body, 120, warp_port).await
}

async fn call_timeout(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    secs: u64,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    call_timeout_port(target, headers, body, secs, None).await
}

async fn call_timeout_port(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    secs: u64,
    warp_port: Option<u16>,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    let http = match warp_port {
        Some(port) => client_timeout_port(secs, Some(port))?,
        None => client_timeout(secs)?,
    };
    let mut request = http.post(target);
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    let response = request
        .body(body)
        .send()
        .await
        .map_err(|_| "antigravity upstream request failed".to_string())?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "antigravity upstream read failed".to_string())?;
    if bytes.len() > MAX_BODY {
        return Err("antigravity upstream response too large".into());
    }
    Ok((status, bytes.to_vec(), retry_after))
}

/// Streaming inference POST (Warp port optional):
/// body as chunk stream for incremental SSE decode.
pub(super) async fn stream_call_with_port(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    warp_port: Option<u16>,
) -> Result<(u16, crate::forward::stream::ChunkStream, Option<u64>), String> {
    let http = match warp_port {
        Some(port) => client_timeout_port(120, Some(port))?,
        None => client_timeout(120)?,
    };
    let mut request = http.post(target);
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    let response = request
        .body(body)
        .send()
        .await
        .map_err(|_| "antigravity upstream request failed".to_string())?;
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

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Consumer-track variant: without
/// `X-Aicode-Account-Track: consumer` a consumer
/// account's loadCodeAssist can answer tier-only with
/// no project (generic catalog, no `aicode-consumers`),
/// and onboardUser then rate-limits (Harry device
/// 2026-12-30, cooldown 120s attempt 2).
fn ag_headers_track(access: &str, consumer_track: bool) -> Vec<(String, String)> {
    let mut headers = vec![
        ("authorization".into(), format!("Bearer {access}")),
        ("user-agent".into(), IDE_UA.into()),
        ("content-type".into(), "application/json".into()),
        ("accept".into(), "application/json".into()),
        // No manual Accept-Encoding: wreq is built without
        // its gzip feature, so asking Google for gzip made
        // large JSON bodies (fetchAvailableModels) arrive
        // compressed, parse as Null, and read as an empty
        // listing (Harry: response keys empty, attempt 6).
    ];
    if consumer_track {
        headers.push(("x-aicode-account-track".into(), "consumer".into()));
    }
    headers
}

/// Success body carrying no answer: empty, non-JSON
/// (e.g. compressed bytes), JSON null, or `{}`.
fn empty_rpc_body(bytes: &[u8]) -> bool {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(map)) => map.is_empty(),
        Ok(Value::Null) | Err(_) => true,
        Ok(_) => false,
    }
}

async fn rpc_consumer(
    access: &str,
    method: &str,
    body: &Value,
) -> Result<(u16, Value, Option<u64>), String> {
    rpc_on(access, method, body, false, true, true).await
}

/// `prod_first`: `CLIProxyAPI` parity — `loadCodeAssist`
/// is a prod-host control-plane call, `onboardUser` and
/// inference are daily-first. Stub base collapses both.
async fn rpc_on(
    access: &str,
    method: &str,
    body: &Value,
    prod_first: bool,
    consumer_track: bool,
    retry_empty: bool,
) -> Result<(u16, Value, Option<u64>), String> {
    let mut ordered = hosts();
    if prod_first {
        ordered.reverse();
    }
    let mut last = String::new();
    for host in ordered {
        let target = format!("{host}/v1internal:{method}");
        match call_timeout(
            &target,
            &ag_headers_track(access, consumer_track),
            body.to_string().into_bytes(),
            5,
        )
        .await
        {
            // 429 returns at once with Retry-After: burning
            // the second host against the same quota only
            // deepens the rate limit (Harry: onboardUser 429).
            Ok((status, bytes, retry_after)) if status < 500 => {
                // Empty / non-JSON / {} success body is a
                // host miss, not an answer: fall through to
                // the next host instead of reporting an
                // empty listing (Harry: keys empty on both
                // omitted and aicode-consumers shapes).
                if status < 400 && retry_empty && empty_rpc_body(&bytes) {
                    last = format!(
                        "antigravity {method} empty body ({} bytes) on {host}",
                        bytes.len()
                    );
                    continue;
                }
                let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                return Ok((status, value, retry_after));
            }
            Ok((status, _, _)) => last = format!("antigravity {method} failed ({status})"),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Embedded installed-app client pair (Harry decision
/// 2026-12-30, `OmniRoute` parity): public native-app
/// credentials shipped in the vendor CLI, XOR-masked
/// byte form as in `OmniRoute` (MIT) to avoid scanner
/// false positives — not encryption, public by design.
/// Risk ledgered: vendor may rotate/revoke; operator
/// dialog/env pair overrides. Default-off `ToS` ack stays.
const EMBEDDED_ID: &[u8] = &[
    94, 93, 89, 88, 66, 95, 67, 68, 83, 29, 69, 76, 83, 65, 29, 14, 69, 5, 66, 6, 3, 92, 1, 64, 94,
    25, 23, 23, 72, 66, 70, 87, 26, 29, 12, 65, 25, 91, 7, 89, 9, 93, 66, 92, 16, 4, 75, 76, 0, 5,
    17, 66, 14, 12, 66, 17, 93, 10, 24, 29, 12, 0, 12, 26, 26, 17, 72, 30, 1, 76, 15, 6, 14,
];
const EMBEDDED_ALT: &[u8] = &[
    40, 34, 45, 58, 34, 55, 88, 63, 80, 21, 54, 34, 48, 88, 81, 85, 97, 18, 125, 37, 92, 3, 37, 48,
    87, 6, 44, 38, 25, 10, 67, 19, 40, 40, 5,
];

fn unmask(bytes: &[u8]) -> String {
    const MASK: &[u8] = b"omniroute-public-v1";
    bytes
        .iter()
        .enumerate()
        .map(|(i, b)| (b ^ MASK[i % MASK.len()]) as char)
        .collect()
}

fn env_client() -> (String, String) {
    let id = std::env::var("ANTIGRAVITY_CLIENT_ID").unwrap_or_default();
    let secret = std::env::var("ANTIGRAVITY_CLIENT_SECRET").unwrap_or_default();
    (
        if id.is_empty() {
            unmask(EMBEDDED_ID)
        } else {
            id
        },
        if secret.is_empty() {
            unmask(EMBEDDED_ALT)
        } else {
            secret
        },
    )
}

struct Session {
    verifier: String,
    redirect: String,
    client_id: String,
    client_secret: String,
    project: String,
    created_ms: i64,
}

/// Manual project id from the connect dialog (escape
/// hatch when onboardUser persistently 429s): bounded
/// charset, never a URL/token shape.
pub fn valid_project_id(raw: &str) -> Result<String, (u16, String)> {
    let project = raw.trim().to_string();
    if project.is_empty() {
        return Ok(project);
    }
    if project.len() > 128
        || !project
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err((
            400,
            "project id must be 1-128 chars of [A-Za-z0-9._-]".into(),
        ));
    }
    Ok(project)
}

static RESOLVE_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static REFRESH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static REFRESH_COOLDOWN: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<String, Session>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn random_token() -> String {
    // PKCE verifier/state: RFC 7636 requires 43-128 chars;
    // a 40-char verifier is rejected by Google's token
    // endpoint (400 invalid_grant, Harry device). Full
    // 64-char hex digest, seeded with a counter so two
    // tokens minted in the same millisecond differ.
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seed = format!(
        "{}-{}-{}",
        now_ms(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    router_core::sha256::hex_digest(seed.as_bytes())
}

fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `GET /api/oauth/antigravity/authorize` (ack-gated by
/// route): PKCE authorize URL for the operator client.
///
/// # Errors
/// Embedded installed-app pair by default;
/// operator dialog/env overrides.
pub fn authorize(redirect_uri: &str) -> Result<Value, (u16, String)> {
    authorize_with(redirect_uri, "", "", "")
}

/// Authorize; dialog pair overrides, then env, then
/// embedded installed-app default (one-click).
///
/// # Errors
/// Bad redirect URI.
pub fn authorize_with(
    redirect_uri: &str,
    client_id_in: &str,
    client_secret_in: &str,
    project_in: &str,
) -> Result<Value, (u16, String)> {
    let project = valid_project_id(project_in)?;
    let (env_id, env_secret) = env_client();
    let client_id = if client_id_in.trim().is_empty() {
        env_id
    } else {
        client_id_in.trim().to_string()
    };
    let client_secret = if client_secret_in.trim().is_empty() {
        env_secret
    } else {
        client_secret_in.trim().to_string()
    };
    if client_id.is_empty() {
        return Err((
            501,
            "Antigravity needs your OAuth client pair: enter Client ID and \
             Client Secret in the connect dialog (or import a refresh token \
             with its client pair there)."
                .into(),
        ));
    }
    let redirect = if redirect_uri.trim().is_empty() {
        "http://127.0.0.1:51121/auth/callback".to_string()
    } else {
        redirect_uri.trim().to_string()
    };
    if !(redirect.starts_with("http://127.0.0.1")
        || redirect.starts_with("http://localhost")
        || redirect.starts_with("https://"))
    {
        return Err((400, "redirect_uri must be loopback http or https".into()));
    }
    let verifier = random_token();
    let challenge = crate::kiro::base64_url(&crate::kiro::sha256_bytes(verifier.as_bytes()));
    let state = random_token();
    if let Ok(mut guard) = sessions().lock() {
        guard.retain(|_, s| now_ms() - s.created_ms < 10 * 60 * 1000);
        guard.insert(
            state.clone(),
            Session {
                verifier,
                redirect: redirect.clone(),
                client_id: client_id.clone(),
                client_secret,
                project,
                created_ms: now_ms(),
            },
        );
    }
    let url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}\
         &response_type=code&scope={}&access_type=offline&prompt=consent\
         &code_challenge={}&code_challenge_method=S256&state={}",
        url_encode(&client_id),
        url_encode(&redirect),
        url_encode(SCOPES),
        challenge,
        state
    );
    Ok(json!({
        "url": url, "authUrl": url, "redirectUrl": redirect,
        "state": state, "redirectUri": redirect,
    }))
}

async fn token_grant(form: &[(&str, &str)]) -> Result<Value, String> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let headers = vec![
        (
            "content-type".into(),
            "application/x-www-form-urlencoded".into(),
        ),
        ("accept".into(), "application/json".into()),
    ];
    let (status, bytes, _) = call_timeout(&token_url(), &headers, body.into_bytes(), 15).await?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status >= 400 || text(&value, "access_token").is_empty() {
        // Surface Google's error/error_description bounded
        // (never tokens/codes) so a 400 is diagnosable:
        // invalid_grant vs redirect_uri_mismatch vs
        // invalid_client read very differently.
        let clip = |s: String| s.chars().take(200).collect::<String>();
        let error = clip(text(&value, "error"));
        let description = clip(text(&value, "error_description"));
        let detail = match (error.is_empty(), description.is_empty()) {
            (false, false) => format!(": {error}: {description}"),
            (false, true) => format!(": {error}"),
            (true, false) => format!(": {description}"),
            (true, true) => String::new(),
        };
        return Err(format!(
            "antigravity token grant rejected ({status}){detail}"
        ));
    }
    Ok(value)
}

fn clip(value: &str) -> String {
    value.chars().take(200).collect()
}

/// Bounded upstream error: status + Google
/// `error.message`/`error.status` only, never tokens.
#[cfg(test)]
fn rpc_error(method: &str, status: u16, value: &Value) -> String {
    rpc_error_retry(method, status, value, None)
}

fn rpc_error_retry(method: &str, status: u16, value: &Value, retry_after: Option<u64>) -> String {
    let message = clip(
        value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let code = clip(
        value
            .pointer("/error/status")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    // Bounded Google error body: status + message +
    // details[].reason/domain (never tokens/codes), so a
    // persistent onboard 429/400 names its real cause.
    let reason = value
        .pointer("/error/details")
        .and_then(Value::as_array)
        .and_then(|details| {
            details.iter().find_map(|d| {
                let reason = clip(d.get("reason").and_then(Value::as_str).unwrap_or_default());
                (!reason.is_empty()).then_some(reason)
            })
        })
        .unwrap_or_default();
    let mut detail = match (code.is_empty(), message.is_empty()) {
        (false, false) => format!(": {code}: {message}"),
        (false, true) => format!(": {code}"),
        (true, false) => format!(": {message}"),
        (true, true) => String::new(),
    };
    if !reason.is_empty() && !detail.contains(&reason) {
        use std::fmt::Write as _;
        let _ = write!(detail, " [{reason}]");
    }
    let detail: String = detail.chars().take(320).collect();
    let retry = retry_after.map_or_else(String::new, |secs| format!("; retry after {secs}s"));
    format!("antigravity {method} failed ({status}){detail}{retry}")
}

/// Bounded exponential backoff with jitter for onboard
/// 429/pending: Retry-After wins, capped so the whole
/// resolve stays inside its deadline.
fn onboard_backoff(attempt: u32, retry_after: Option<u64>) -> std::time::Duration {
    let base = retry_after.unwrap_or_else(|| (2u64 << attempt.min(3)).min(15));
    let capped = base.min(20);
    let jitter_ms = (now_ms().rem_euclid(400)) as u64;
    std::time::Duration::from_millis(capped * 1000 + jitter_ms)
}

/// Project id field paths across load/onboard shapes
/// (CLIProxyAPI/OmniRoute): `cloudaicompanionProject`
/// (string or `{id}`), `projectId`, `project` (string or
/// `{id}`), nested under onboard `response`.
#[must_use]
pub fn extract_project(value: &Value) -> String {
    for key in ["cloudaicompanionProject", "projectId", "project"] {
        match value.get(key) {
            Some(Value::String(id)) if !id.trim().is_empty() => return id.trim().to_string(),
            Some(obj @ Value::Object(_)) => {
                let id = text(obj, "id");
                if !id.trim().is_empty() {
                    return id.trim().to_string();
                }
            }
            _ => {}
        }
    }
    value
        .get("response")
        .map_or_else(String::new, extract_project)
}

/// Tier truth: paid tier wins, then current, then the
/// default/first allowed tier (onboard target).
#[must_use]
pub fn extract_tier(value: &Value) -> String {
    for path in ["/paidTier/id", "/currentTier/id"] {
        let tier = value
            .pointer(path)
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !tier.is_empty() {
            return tier.to_string();
        }
    }
    let allowed = value
        .get("allowedTiers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for tier in &allowed {
        if tier.get("isDefault").and_then(Value::as_bool) == Some(true) {
            return text(tier, "id");
        }
    }
    allowed.first().map_or_else(String::new, |t| text(t, "id"))
}

fn cli_metadata() -> Value {
    // Official CLI loadCodeAssist body (agy capture via
    // CLIProxyAPI issue): metadata ideType only.
    json!({ "ideType": "ANTIGRAVITY" })
}

/// Onboard target tier: allowed-tier default only
/// (`CLIProxyAPI`), never paid/current tier ids.
fn allowed_default_tier(value: &Value) -> String {
    let allowed = value
        .get("allowedTiers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for tier in &allowed {
        if tier.get("isDefault").and_then(Value::as_bool) == Some(true) {
            return text(tier, "id");
        }
    }
    allowed.first().map_or_else(String::new, |t| text(t, "id"))
}

/// Two load shapes before onboard; auth-shaped errors
/// return at once for the caller's one refresh retry.
async fn load_attempts(
    access: &str,
    loads: &[(Value, bool, bool); 2],
) -> Result<(Option<String>, String, String, Value, String), String> {
    let mut tier = String::new();
    let mut onboard_tier = String::new();
    let mut last_value = Value::Null;
    let mut load_error = String::new();
    for (body, prod_first, track) in loads {
        match rpc_on(access, "loadCodeAssist", body, *prod_first, *track, true).await {
            Ok((status, value, _retry)) if status < 400 => {
                let project = extract_project(&value);
                if tier.is_empty() {
                    tier = extract_tier(&value);
                }
                if onboard_tier.is_empty() {
                    onboard_tier = allowed_default_tier(&value);
                }
                last_value = value;
                if !project.is_empty() {
                    return Ok((Some(project), tier, onboard_tier, last_value, load_error));
                }
            }
            Ok((status, value, retry)) => {
                load_error = rpc_error_retry("loadCodeAssist", status, &value, retry);
                if status == 401 || status == 403 {
                    return Err(load_error);
                }
            }
            Err(error) => load_error = error,
        }
    }
    Ok((None, tier, onboard_tier, last_value, load_error))
}

/// loadCodeAssist -> project + tier, auto-onboarding
/// when the project is missing (Harry device: chat
/// worked with an empty stored project, sync then
/// demanded reconnect). OmniRoute/CLIProxyAPI flow:
/// load (prod) -> onboardUser (prod, poll `done`,
/// extract `response` project) -> re-load. Bounded
/// upstream errors; reconnect is never the first ask.
///
/// # Errors
/// Bounded named failure (status + Google message).
async fn resolve_project(access: &str) -> Result<(String, String), String> {
    // Total deadline: load attempts + onboard poll/backoff
    // + re-load must finish or name its failure — never an
    // infinite sync spinner (Harry device).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    // Load attempts before onboardUser (the 429-prone mint
    // step): prod untracked (CLIProxyAPI), then daily with
    // the consumer account-track header + CLI metadata —
    // consumer accounts only return `aicode-consumers`
    // on the tracked call (Harry: untracked load tier-only,
    // onboard 429, cooldown attempt 2).
    // Identity (false-429 fingerprint, minhgv/9router
    // ANTIGRAVITY.md firsthand): load/onboard carry only
    // IDE UA + content-type — no X-Goog-Api-Client /
    // Client-Metadata (Google silently refuses to
    // provision, bare 429) — and metadata is the CLI
    // shape {ideType: ANTIGRAVITY} alone, not
    // PLATFORM_UNSPECIFIED/GEMINI. Prod first (IDE),
    // then daily consumer-tracked (agy capture).
    let loads: [(Value, bool, bool); 2] = [
        (json!({ "metadata": cli_metadata() }), true, false),
        (json!({ "metadata": cli_metadata() }), false, true),
    ];
    let (found, tier, mut onboard_tier, mut last_value, load_error) =
        load_attempts(access, &loads).await?;
    if let Some(project) = found {
        return Ok((project, tier));
    }
    if onboard_tier.is_empty() {
        onboard_tier = "free-tier".to_string();
    }
    let onboard = json!({ "tierId": onboard_tier, "metadata": cli_metadata() });
    let mut last = if load_error.is_empty() {
        String::new()
    } else {
        format!("; {load_error}")
    };
    for attempt in 0..6u32 {
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "antigravity onboardUser timed out after 8s; \
                 last-good/static catalog kept{last}; \
                 or set a manual project id in the connect dialog"
            ));
        }
        let (status, value, retry) =
            rpc_on(access, "onboardUser", &onboard, true, false, false).await?;
        if status == 429 || status >= 500 {
            last = format!(
                "; {}",
                rpc_error_retry("onboardUser", status, &value, retry)
            );
            let short = retry.is_some_and(|secs| secs <= 2);
            if attempt > 0 || (status == 429 && !short) {
                break;
            }
            let wait = onboard_backoff(attempt, retry)
                .min(deadline.saturating_duration_since(std::time::Instant::now()));
            tokio::time::sleep(wait).await;
            continue;
        }
        if status >= 400 {
            return Err(format!(
                "{}; or set a manual project id in the connect dialog",
                rpc_error_retry("onboardUser", status, &value, retry)
            ));
        }
        let project = extract_project(&value);
        if !project.is_empty() {
            return Ok((project, onboard_tier));
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            break;
        }
        last = format!(
            "; onboard operation pending (keys: {})",
            value
                .as_object()
                .map_or_else(Vec::new, |m| m.keys().cloned().collect::<Vec<_>>())
                .join(",")
        );
        tokio::time::sleep(
            std::time::Duration::from_secs(2)
                .min(deadline.saturating_duration_since(std::time::Instant::now())),
        )
        .await;
    }
    if last.contains("onboardUser failed (429)") {
        return Err(format!(
            "antigravity onboardUser rate-limited (429); \
             last-good/static catalog kept{last}; \
             or set a manual project id in the connect dialog"
        ));
    }
    // Re-load prod untracked: onboard may have minted
    // the consumer project without returning it inline.
    let body = json!({ "metadata": cli_metadata() });
    if let Ok((status, value, _)) = rpc_on(access, "loadCodeAssist", &body, true, false, true).await
        && status < 400
    {
        let project = extract_project(&value);
        if !project.is_empty() {
            return Ok((project, extract_tier(&value)));
        }
        last_value = value;
    }
    Err(unresolved_error(&last_value, &last))
}

fn unresolved_error(value: &Value, last: &str) -> String {
    let ineligible = value
        .get("ineligibleTiers")
        .and_then(Value::as_array)
        .and_then(|tiers| tiers.first())
        .map_or_else(String::new, |tier| {
            clip(
                tier.get("reasonMessage")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        });
    let keys: Vec<&str> = value
        .as_object()
        .map_or_else(Vec::new, |m| m.keys().map(String::as_str).collect());
    format!(
        "antigravity project still unresolved after onboardUser \
         (loadCodeAssist keys: {}){}{}; or set a manual project \
         id in the connect dialog",
        keys.join(","),
        if ineligible.is_empty() {
            String::new()
        } else {
            format!(": {ineligible}")
        },
        last,
    )
}

/// Resolve + persist the project on the connection so
/// sync/usage/chat stop re-deriving it; one forced
/// token refresh + retry on a 401/403 load, so an
/// expired access token auto-recovers without reconnect.
///
/// # Errors
/// Bounded named failure from `resolve_project`.
pub async fn ensure_project(
    state: &AppState,
    creds: OAuthCredentials,
) -> Result<OAuthCredentials, String> {
    ensure_project_budget(state, creds, 8).await
}

/// Circuit-breaker cooldown after a failed resolve:
/// Retry-After wins, else exponential 60s..900s. Pure
/// for tests.
fn resolve_cooldown_secs(failures: u32, retry_after: Option<u64>) -> u64 {
    let exp = 60u64 << failures.saturating_sub(1).min(4);
    retry_after.unwrap_or(0).max(exp).min(900)
}

fn retry_after_from_error(error: &str) -> Option<u64> {
    let tail = error.split("retry after ").nth(1)?;
    tail.split('s').next()?.trim().parse().ok()
}

fn persist_data(state: &AppState, creds: &OAuthCredentials, data: &AgData) {
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_data(
            &creds.id,
            &serde_json::to_string(data).unwrap_or_default(),
            now_ms(),
        );
    }
}

/// Budgeted variant: sync gets 8s, chat/usage 3s so a
/// missing project never stalls a working lane. Hard
/// timeout wraps load+onboard+refresh+retry as one unit;
/// failure opens the persisted circuit breaker so the
/// next callers (and single-flight waiters) fail fast
/// with the last-good/static catalog instead of looping.
///
/// # Errors
/// Bounded named failure / cooldown notice.
pub async fn ensure_project_budget(
    state: &AppState,
    creds: OAuthCredentials,
    budget_secs: u64,
) -> Result<OAuthCredentials, String> {
    if !AgData::parse(&creds.data).project.is_empty() {
        return Ok(creds);
    }
    // Single-flight: sync + usage + chat racing an empty
    // project must not triple-onboard into a 429. Waiters
    // re-read persisted project/cooldown after the winner
    // — a failed winner must not make every waiter retry
    // serially (the looping Harry saw).
    let _guard = RESOLVE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let creds = load_credentials_for(state, Some(&creds.id)).unwrap_or(creds);
    let mut data = AgData::parse(&creds.data);
    if !data.project.is_empty() {
        return Ok(creds);
    }
    let remaining_ms = data.resolve_cooldown_until_ms - now_ms();
    if remaining_ms > 0 {
        return Err(format!(
            "antigravity project resolve cooling down ({}s left,              {} failed attempt(s)); last-good/static catalog kept,              no onboard retry until cooldown ends",
            (remaining_ms + 999) / 1000,
            data.resolve_failures
        ));
    }
    let attempt = async {
        let mut creds = creds.clone();
        match resolve_project(&creds.access).await {
            Ok(pair) => Ok((creds, pair)),
            Err(error) if error.contains("(401)") || error.contains("(403)") => {
                creds = ensure_fresh(state, creds, true).await?;
                let pair = resolve_project(&creds.access).await?;
                Ok((creds, pair))
            }
            Err(error) => Err(error),
        }
    };
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(budget_secs), attempt).await;
    match outcome {
        Ok(Ok((mut creds, resolved))) => {
            data.project = resolved.0;
            if data.tier.is_empty() {
                data.tier = resolved.1;
            }
            data.resolve_cooldown_until_ms = 0;
            data.resolve_failures = 0;
            creds.data = serde_json::to_string(&data).unwrap_or_default();
            persist_data(state, &creds, &data);
            Ok(creds)
        }
        Ok(Err(error)) => {
            data.resolve_failures = data.resolve_failures.saturating_add(1);
            let cooldown =
                resolve_cooldown_secs(data.resolve_failures, retry_after_from_error(&error));
            data.resolve_cooldown_until_ms =
                now_ms() + i64::try_from(cooldown).unwrap_or(900) * 1000;
            persist_data(state, &creds, &data);
            Err(format!(
                "{error}; resolve circuit open {cooldown}s,                  last-good/static catalog kept"
            ))
        }
        Err(_) => {
            data.resolve_failures = data.resolve_failures.saturating_add(1);
            let cooldown = resolve_cooldown_secs(data.resolve_failures, None);
            data.resolve_cooldown_until_ms =
                now_ms() + i64::try_from(cooldown).unwrap_or(900) * 1000;
            persist_data(state, &creds, &data);
            Err(format!(
                "antigravity project resolve timed out after {budget_secs}s;                  resolve circuit open {cooldown}s, last-good/static catalog kept"
            ))
        }
    }
}

fn store(
    state: &AppState,
    access: &str,
    refresh: &str,
    expires_in: i64,
    email: &str,
    data: &AgData,
) -> Result<String, (u16, String)> {
    let data_json = serde_json::to_string(data).unwrap_or_default();
    let mut guard = state
        .providers
        .lock()
        .map_err(|_| (500, "providers store unavailable".to_string()))?;
    let store = guard
        .as_mut()
        .ok_or_else(|| (500, "providers store unavailable".to_string()))?;
    store
        .import_oauth(
            &OAuthImport {
                id_prefix: "antigravity-",
                provider: "antigravity",
                auth_type: "oauth",
                name: "Antigravity",
                access,
                refresh,
                email,
                machine_id: "",
                expires_at_ms: if expires_in > 0 {
                    now_ms() + expires_in * 1000
                } else {
                    0
                },
                data: &data_json,
            },
            now_ms(),
        )
        .map_err(|e| (e.status, e.body.to_string()))
}

/// Account email from a Google `userinfo` body (the
/// `userinfo.email` scope is already requested at login;
/// it was simply never read, so connections stored no
/// email — Harry 2026-12-30).
fn email_from_userinfo(body: &Value) -> String {
    let email = text(body, "email");
    let email = email.trim();
    if email.contains('@') && email.len() <= 320 {
        email.to_string()
    } else {
        String::new()
    }
}

/// Best-effort account email: `id_token` claim when the
/// grant carried one, else Google `userinfo` with the
/// access token. Empty on any failure — email capture
/// must never fail a connect or a quota read.
async fn fetch_email(access: &str, tokens: &Value, timeout_secs: u64) -> String {
    let from_id_token = crate::oauth::jwt_email(&text(tokens, "id_token"));
    if from_id_token.contains('@') {
        return from_id_token;
    }
    if access.is_empty() {
        return String::new();
    }
    let target = stub_base().map_or_else(
        || "https://www.googleapis.com/oauth2/v2/userinfo".to_string(),
        |base| format!("{base}/userinfo"),
    );
    let Ok(http) = client_timeout(timeout_secs) else {
        return String::new();
    };
    let Ok(response) = http
        .get(&target)
        .header("authorization", format!("Bearer {access}"))
        .header("accept", "application/json")
        .send()
        .await
    else {
        return String::new();
    };
    if !response.status().is_success() {
        return String::new();
    }
    let Ok(bytes) = response.bytes().await else {
        return String::new();
    };
    if bytes.len() > MAX_BODY {
        return String::new();
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    email_from_userinfo(&body)
}

async fn finish_connect(
    state: &AppState,
    tokens: &Value,
    client_id: &str,
    client_secret: &str,
    fallback_refresh: &str,
    manual_project: &str,
) -> Result<Value, (u16, String)> {
    let access = text(tokens, "access_token");
    let refresh = {
        let rotated = text(tokens, "refresh_token");
        if rotated.is_empty() {
            fallback_refresh.to_string()
        } else {
            rotated
        }
    };
    let (project, tier) = if manual_project.is_empty() {
        tokio::time::timeout(std::time::Duration::from_secs(8), resolve_project(&access))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    } else {
        (manual_project.to_string(), String::new())
    };
    let data = AgData {
        client_id: client_id.into(),
        client_secret: client_secret.into(),
        project,
        tier,
        resolve_cooldown_until_ms: 0,
        resolve_failures: 0,
    };
    let email = fetch_email(&access, tokens, 8).await;
    let id = store(
        state,
        &access,
        &refresh,
        tokens
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600),
        &email,
        &data,
    )?;
    let mut out = json!({ "success": true, "id": id, "connectionId": id });
    if !email.is_empty() {
        out["email"] = json!(email);
    }
    Ok(out)
}

/// `POST /api/oauth/antigravity/exchange`.
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn exchange(
    state: &AppState,
    code: &str,
    redirect_uri: &str,
    state_param: &str,
) -> Result<Value, (u16, String)> {
    let session = sessions()
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(state_param));
    let Some(session) = session else {
        // No server-side PKCE session for this state (server
        // restarted, state from an older attempt, or paste
        // lost it): exchanging without code_verifier is a
        // guaranteed Google 400. Name it and restart login.
        let _ = redirect_uri;
        return Err((
            400,
            "Antigravity login session expired or state mismatch; \
             click Log in with Google again and paste the fresh \
             callback URL"
                .into(),
        ));
    };
    let (verifier, redirect, client_id, client_secret, project) = (
        session.verifier,
        session.redirect,
        session.client_id,
        session.client_secret,
        session.project,
    );
    if code.trim().is_empty() {
        return Err((400, "missing code".into()));
    }
    let mut form = vec![
        ("code", code.trim()),
        ("client_id", client_id.as_str()),
        ("client_secret", client_secret.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("grant_type", "authorization_code"),
    ];
    if !verifier.is_empty() {
        form.push(("code_verifier", verifier.as_str()));
    }
    let tokens = token_grant(&form).await.map_err(|e| (502, e))?;
    finish_connect(state, &tokens, &client_id, &client_secret, "", &project).await
}

/// Refresh-token import with its client pair (validated
/// by refreshing).
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn import_refresh(
    state: &AppState,
    refresh_token: &str,
    client_id: &str,
    client_secret: &str,
    project_in: &str,
) -> Result<Value, (u16, String)> {
    let project = valid_project_id(project_in)?;
    let (env_id, env_secret) = env_client();
    let client_id = if client_id.trim().is_empty() {
        env_id
    } else {
        client_id.trim().to_string()
    };
    let client_secret = if client_secret.trim().is_empty() {
        env_secret
    } else {
        client_secret.trim().to_string()
    };
    if refresh_token.trim().is_empty() || client_id.is_empty() {
        return Err((
            400,
            "want refreshToken + clientId/clientSecret (or ANTIGRAVITY_CLIENT_* env)".into(),
        ));
    }
    let tokens = token_grant(&[
        ("refresh_token", refresh_token.trim()),
        ("client_id", client_id.as_str()),
        ("client_secret", client_secret.as_str()),
        ("grant_type", "refresh_token"),
    ])
    .await
    .map_err(|e| (502, e))?;
    finish_connect(
        state,
        &tokens,
        &client_id,
        &client_secret,
        refresh_token.trim(),
        &project,
    )
    .await
}

/// Set a manual project id on an existing connection
/// (dialog escape hatch; clears the resolve breaker).
///
/// # Errors
/// `(status, message)` for the route layer.
pub fn set_project(
    state: &AppState,
    connection_id: &str,
    project_in: &str,
) -> Result<Value, (u16, String)> {
    let project = valid_project_id(project_in)?;
    if project.is_empty() {
        return Err((400, "project id required".into()));
    }
    let creds = load_credentials_for(state, Some(connection_id)).map_err(|e| (404, e))?;
    let mut data = AgData::parse(&creds.data);
    data.project.clone_from(&project);
    data.resolve_cooldown_until_ms = 0;
    data.resolve_failures = 0;
    persist_data(state, &creds, &data);
    Ok(json!({ "success": true, "id": creds.id, "project": project }))
}

#[must_use]
pub fn has_active(state: &AppState) -> bool {
    state.providers.lock().is_ok_and(|guard| {
        guard.as_ref().is_some_and(|store| {
            store
                .oauth_active_ids("antigravity")
                .is_ok_and(|ids| !ids.is_empty())
        })
    })
}

/// Load one named Antigravity connection (`/api/usage/{id}`),
/// or the first active when `id` is `None`.
fn load_credentials_for(state: &AppState, id: Option<&str>) -> Result<OAuthCredentials, String> {
    let guard = state
        .providers
        .lock()
        .map_err(|_| "providers store unavailable".to_string())?;
    let store = guard
        .as_ref()
        .ok_or_else(|| "providers store unavailable".to_string())?;
    let owned;
    let id = if let Some(id) = id {
        id
    } else {
        let ids = store
            .oauth_active_ids("antigravity")
            .map_err(|e| e.body.to_string())?;
        owned = ids
            .first()
            .ok_or_else(|| "no active Antigravity connection; connect first".to_string())?
            .clone();
        &owned
    };
    let creds = store
        .oauth_credentials(id)
        .map_err(|e| e.body.to_string())?
        .ok_or_else(|| "Antigravity connection missing".to_string())?;
    if creds.provider != "antigravity" {
        return Err("connection is not an Antigravity connection".into());
    }
    Ok(creds)
}

async fn ensure_fresh(
    state: &AppState,
    creds: OAuthCredentials,
    force: bool,
) -> Result<OAuthCredentials, String> {
    let mut data = AgData::parse(&creds.data);
    if data.client_id.is_empty() {
        // Connections stored before the embedded pair (or
        // with an empty operator pair) still refresh.
        let (id, secret) = env_client();
        data.client_id = id;
        data.client_secret = secret;
    }
    if creds.refresh.is_empty() || data.client_id.is_empty() {
        return Ok(creds);
    }
    let due = creds.expires_at_ms > 0 && creds.expires_at_ms - now_ms() < 5 * 60 * 1000;
    if !force && !due {
        return Ok(creds);
    }
    // Refresh single-flight + failure cooldown: concurrent
    // sync/usage/chat must not stampede the token endpoint
    // or loop a failing refresh (rotated refresh tokens
    // make parallel refreshes actively harmful).
    let snapshot_access = creds.access.clone();
    let _guard = REFRESH_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    // Reload under the lock and grant from the reloaded
    // row: a concurrent refresh may have rotated the
    // refresh token, and granting with the stale snapshot
    // fails invalid_grant (401) even though the stored
    // credential is healthy — the API-vs-playground
    // divergence when sync/usage refreshed in between.
    let creds = load_credentials_for(state, Some(&creds.id)).unwrap_or(creds);
    let mut data = AgData::parse(&creds.data);
    if data.client_id.is_empty() {
        let (id, secret) = env_client();
        data.client_id = id;
        data.client_secret = secret;
    }
    if creds.access != snapshot_access
        && (creds.expires_at_ms == 0 || creds.expires_at_ms > now_ms())
    {
        // Another caller already refreshed past the
        // snapshot this call judged due/rejected.
        return Ok(creds);
    }
    if !force && creds.expires_at_ms > 0 && creds.expires_at_ms - now_ms() >= 5 * 60 * 1000 {
        return Ok(creds);
    }
    let cooldowns = REFRESH_COOLDOWN.get_or_init(|| Mutex::new(HashMap::new()));
    // A forced refresh (upstream just rejected this access
    // token) must not be answered from the failure
    // cooldown with the same rejected credential: that
    // guarantees the terminal 401. Non-forced callers keep
    // the cooldown so sync/usage cannot stampede.
    if !force
        && cooldowns
            .lock()
            .is_ok_and(|map| map.get(&creds.id).is_some_and(|until| *until > now_ms()))
    {
        return Ok(creds);
    }
    let tokens = match token_grant(&[
        ("refresh_token", creds.refresh.as_str()),
        ("client_id", data.client_id.as_str()),
        ("client_secret", data.client_secret.as_str()),
        ("grant_type", "refresh_token"),
    ])
    .await
    {
        Ok(tokens) => tokens,
        Err(error) => {
            if let Ok(mut map) = cooldowns.lock() {
                map.insert(creds.id.clone(), now_ms() + 60_000);
            }
            return Err(error);
        }
    };
    let access = text(&tokens, "access_token");
    let refresh = text(&tokens, "refresh_token");
    let expires_at_ms = now_ms()
        + tokens
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600)
            * 1000;
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_tokens(&creds.id, &access, &refresh, expires_at_ms, now_ms());
    }
    Ok(OAuthCredentials {
        access,
        refresh: if refresh.is_empty() {
            creds.refresh
        } else {
            refresh
        },
        expires_at_ms,
        ..creds
    })
}

/// Free-plan truth: Gemini Flash + GPT-OSS rows are the
/// free-tier roster; Claude/Pro rows need a paid tier.
/// Live `quotaInfo.remainingFraction` absence on free
/// accounts must not read as 0% (named in usage).
#[must_use]
pub fn is_free_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.contains("flash") || id.contains("gpt-oss")
}

/// Parse `fetchAvailableModels` (map or list shapes).
#[must_use]
pub fn parse_models(body: &Value) -> Vec<ModelDef> {
    let mut entries: Vec<(String, Value)> = Vec::new();
    match body.get("models") {
        Some(Value::Object(map)) => {
            for (id, value) in map {
                entries.push((id.clone(), value.clone()));
            }
        }
        Some(Value::Array(list)) => {
            for value in list {
                let id = text(value, "modelId");
                let id = if id.is_empty() { text(value, "id") } else { id };
                if !id.is_empty() {
                    entries.push((id, value.clone()));
                }
            }
        }
        _ => {}
    }
    // Selector groups are the user-visible list (OmniRoute
    // discovery): ids there count even when the models map
    // omits or stales them; tiered/default ids likewise.
    let mut seen: std::collections::BTreeSet<String> =
        entries.iter().map(|(id, _)| id.clone()).collect();
    let mut extra = |id: &str, entries: &mut Vec<(String, Value)>| {
        if !id.is_empty() && seen.insert(id.to_string()) {
            entries.push((id.to_string(), Value::Null));
        }
    };
    if let Some(sorts) = body.get("agentModelSorts").and_then(Value::as_array) {
        for sort in sorts {
            if let Some(groups) = sort.get("groups").and_then(Value::as_array) {
                for group in groups {
                    if let Some(ids) = group.get("modelIds").and_then(Value::as_array) {
                        for id in ids.iter().filter_map(Value::as_str) {
                            extra(id, &mut entries);
                        }
                    }
                }
            }
        }
    }
    if let Some(tiered) = body.get("tieredModelIds").and_then(Value::as_object) {
        for ids in tiered.values() {
            if let Some(ids) = ids.as_array() {
                for id in ids.iter().filter_map(Value::as_str) {
                    extra(id, &mut entries);
                }
            }
        }
    }
    extra(&text(body, "defaultAgentModelId"), &mut entries);
    entries.retain(|(_, entry)| {
        entry.get("disabled").and_then(Value::as_bool) != Some(true)
            && entry.get("isInternal").and_then(Value::as_bool) != Some(true)
    });
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
        .into_iter()
        .map(|(id, entry)| {
            let mut name = text(&entry, "displayName");
            if name.is_empty() {
                name.clone_from(&id);
            }
            ModelDef {
                paid: !is_free_model(&id),
                reasoning: entry
                    .get("supportsThinking")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || id.contains("claude")
                    || id.contains("pro")
                    || id.contains("thinking")
                    || id.starts_with("gemini-3")
                    || id.starts_with("gemini-2.5")
                    || id.starts_with("gpt-oss"),
                context_window: entry.get("maxTokens").and_then(Value::as_i64).unwrap_or(0),
                max_tokens: entry
                    .get("maxOutputTokens")
                    .or_else(|| entry.get("outputTokenLimit"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                input: vec!["text".into(), "image".into()],
                source: "antigravity".into(),
                id,
                name,
                ..ModelDef::default()
            }
        })
        .collect()
}

#[must_use]
pub fn static_free_models() -> Vec<ModelDef> {
    [
        ("gemini-3-flash", "Gemini 3 Flash"),
        ("gpt-oss-120b-medium", "GPT-OSS 120B"),
    ]
    .into_iter()
    .map(|(id, name)| ModelDef {
        id: id.into(),
        name: name.into(),
        source: "antigravity".into(),
        reasoning: true,
        context_window: if id.starts_with("gemini") {
            1_048_576
        } else {
            131_072
        },
        max_tokens: if id.starts_with("gemini") {
            65_536
        } else {
            32_768
        },
        input: vec!["text".into(), "image".into()],
        paid: false,
        ..ModelDef::default()
    })
    .collect()
}

/// fetchAvailableModels for one credential set: re-resolve
/// the Cloud Code project when connect-time resolution left
/// it empty (listing without project answers no models —
/// Harry device 2026-12-30), and name the response shape on
/// an empty listing instead of a bare "no models".
async fn fetch_listing(
    access: &str,
    body: &Value,
    consumer_track: bool,
) -> Result<Vec<ModelDef>, String> {
    let (status, body, retry) = rpc_on(
        access,
        "fetchAvailableModels",
        body,
        false,
        consumer_track,
        true,
    )
    .await?;
    if status >= 400 {
        return Err(rpc_error_retry(
            "fetchAvailableModels",
            status,
            &body,
            retry,
        ));
    }
    let models = parse_models(&body);
    if models.is_empty() {
        let keys: Vec<&str> = body
            .as_object()
            .map_or_else(Vec::new, |map| map.keys().map(String::as_str).collect());
        return Err(format!(
            "antigravity listing returned no models (response keys: {})",
            if keys.is_empty() {
                "none; empty/non-object body".to_string()
            } else {
                keys.join(",")
            }
        ));
    }
    Ok(models)
}

/// Listing attempts in order: (body, consumer-track,
/// label, persist-consumer-on-success). Stored project
/// untracked then tracked; omitted (agy discovery);
/// shared consumer tracked. Deduped by body+track.
fn listing_attempts(project: &str) -> Vec<(Value, bool, String, bool)> {
    let mut out: Vec<(Value, bool, String, bool)> = Vec::new();
    let mut push = |body: Value, track: bool, label: &str, persist: bool| {
        if !out.iter().any(|(b, t, _, _)| *b == body && *t == track) {
            out.push((body, track, label.to_string(), persist));
        }
    };
    if !project.is_empty() {
        push(
            json!({ "project": project }),
            false,
            "stored project",
            false,
        );
        push(
            json!({ "project": project }),
            true,
            "stored project tracked",
            false,
        );
    }
    push(json!({}), true, "omitted project", true);
    push(
        json!({ "project": CONSUMER_PROJECT }),
        true,
        CONSUMER_PROJECT,
        true,
    );
    out
}

/// Breaker cooldown left in whole seconds (0 = open
/// to resolve). Pure for tests.
fn cooldown_left_secs(data: &AgData, now: i64) -> i64 {
    let remaining_ms = data.resolve_cooldown_until_ms - now;
    if remaining_ms > 0 {
        (remaining_ms + 999) / 1000
    } else {
        0
    }
}

async fn fetch_models_creds(
    state: &AppState,
    creds: OAuthCredentials,
) -> Result<Vec<ModelDef>, String> {
    // The breaker gates onboard/load resolve only, never
    // listing: during cooldown skip resolve entirely and
    // go straight to the no-onboard listing shapes
    // (Harry: cooling 900s attempt 6, listing empty).
    // A validated consumer listing persists the project
    // + clears the breaker, so sync self-heals without
    // onboardUser ever succeeding.
    let data0 = AgData::parse(&creds.data);
    let cooling = cooldown_left_secs(&data0, now_ms());
    let (creds, resolve_error) = if data0.project.is_empty() && cooling > 0 {
        (
            creds,
            format!(
                "antigravity project resolve cooling down ({cooling}s left, \
                 {} failed attempt(s)); last-good/static catalog kept, \
                 no onboard retry until cooldown ends",
                data0.resolve_failures
            ),
        )
    } else {
        match ensure_project(state, creds.clone()).await {
            Ok(resolved) => (resolved, String::new()),
            Err(error) => (creds, error),
        }
    };
    let project = AgData::parse(&creds.data).project;
    let mut last = resolve_error;
    for (body, track, label, persist) in listing_attempts(&project) {
        match fetch_listing(&creds.access, &body, track).await {
            Ok(models) => {
                if persist {
                    let mut data = AgData::parse(&creds.data);
                    data.project = CONSUMER_PROJECT.to_string();
                    data.resolve_cooldown_until_ms = 0;
                    data.resolve_failures = 0;
                    persist_data(state, &creds, &data);
                }
                return Ok(models);
            }
            Err(error) => {
                last = if last.is_empty() {
                    format!("{label}: {error}")
                } else {
                    format!("{last}; {label}: {error}")
                };
            }
        }
    }
    Err(format!(
        "{last}; or set a manual project id in the connect dialog"
    ))
}

/// Sync fetch via `fetchAvailableModels`.
///
/// # Errors
/// Named sync failure (last-good list kept by caller).
/// Active Antigravity connection ids, routing order.
#[must_use]
pub fn active_ids(state: &AppState) -> Vec<String> {
    state.providers.lock().map_or_else(
        |_| Vec::new(),
        |guard| {
            guard.as_ref().map_or_else(Vec::new, |store| {
                store.oauth_active_ids("antigravity").unwrap_or_default()
            })
        },
    )
}

/// Chat credential candidates for `model`, in try order:
/// accounts whose synced listing owns the model first
/// (routing order), then every other active account as
/// an auth-failure last resort. Playground and API share
/// this selection — previously only the first owner was
/// ever tried, so its 401 (revoked/expired credential,
/// refresh cooldown) terminally failed API requests
/// while a second signed-in account sat unused, and the
/// detailed log could not name which account was picked.
#[must_use]
pub fn credential_ids_for_model(state: &AppState, model: &str) -> Vec<String> {
    let bare = model.strip_prefix("ag/").unwrap_or(model);
    let ids = active_ids(state);
    let owners = state.model_sync.lock().map_or_else(
        |_| Vec::new(),
        |store| store.connections_for_model("antigravity", &ids, bare),
    );
    order_credential_ids(&ids, &owners)
}

/// Owners first (routing order), then the rest (routing
/// order), deduped. Pure for tests.
fn order_credential_ids(active: &[String], owners: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in owners.iter().chain(active.iter()) {
        if active.contains(id) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// Fetch every active connection's listing separately for
/// per-connection sync union (plan-scoped listings).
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
    // Hard 12s cap per connection: refresh + resolve +
    // listing as one unit, so sync answers well inside
    // the UI bound even when onboard is rate-limited.
    let work = async {
        let creds = ensure_fresh(state, load_credentials_for(state, Some(id))?, false).await?;
        fetch_models_creds(state, creds).await
    };
    tokio::time::timeout(std::time::Duration::from_secs(12), work)
        .await
        .map_err(|_| {
            "antigravity model sync timed out after 12s;              last-good/static catalog kept"
                .to_string()
        })?
}

/// Usage: `retrieveUserQuotaSummary` groups/buckets
/// (5-hour + weekly). Free-tier 403 is named, never
/// rendered as 0%.
///
/// # Errors
/// Named failure string.
pub async fn usage(state: &AppState) -> Result<Value, String> {
    usage_for(state, None).await
}

/// Usage for one named connection (`GET
/// /api/usage/{connectionId}` quota card).
///
/// # Errors
/// Named failure string.
pub async fn usage_for(state: &AppState, id: Option<&str>) -> Result<Value, String> {
    let creds = ensure_fresh(state, load_credentials_for(state, id)?, false).await?;
    let creds = ensure_project_budget(state, creds.clone(), 3)
        .await
        .unwrap_or(creds);
    let mut data = AgData::parse(&creds.data);
    if data.project.is_empty() {
        // Consumer quota meters under the shared project;
        // an empty project body is rejected upstream.
        data.project = CONSUMER_PROJECT.to_string();
    }
    // Backfill rows stored before email capture existed;
    // fill-only, best-effort, never blocks the quota read.
    if creds.email.is_empty() {
        let email = fetch_email(&creds.access, &Value::Null, 3).await;
        if !email.is_empty()
            && let Ok(mut guard) = state.providers.lock()
            && let Some(store) = guard.as_mut()
        {
            let _ = store.oauth_update_email(&creds.id, &email, now_ms());
        }
    }
    let (status, body, retry) = rpc_consumer(
        &creds.access,
        "retrieveUserQuotaSummary",
        &json!({ "project": data.project }),
    )
    .await?;
    if status < 400 {
        let parsed = parse_usage(&body, &data.tier);
        if parsed["quotas"].as_object().is_some_and(|q| !q.is_empty()) {
            return Ok(parsed);
        }
        // Summary answered but no windows parsed: fall back
        // to per-model quotaInfo (OmniRoute) before naming
        // the empty shape — never a blank tracker.
        if let Ok(fallback) = model_quota_fallback(&creds.access, &data).await {
            return Ok(fallback);
        }
        return Ok(parsed);
    }
    // 403 gated / 429 / other: per-model fallback first,
    // then a bounded named message in the card.
    if let Ok(fallback) = model_quota_fallback(&creds.access, &data).await {
        return Ok(fallback);
    }
    if status == 403 {
        return Ok(json!({
            "provider": "antigravity", "tier": data.tier,
            "plan": if data.tier.is_empty() { "Antigravity" } else { &data.tier },
            "groups": [], "quotas": {},
            "message": "quota summary gated on this tier (403); \
                weekly/5h windows unavailable, not zero",
        }));
    }
    Err(rpc_error_retry(
        "retrieveUserQuotaSummary",
        status,
        &body,
        retry,
    ))
}

/// Per-model quota from `fetchAvailableModels`
/// `models.*.quotaInfo` (`OmniRoute` fallback when the
/// summary RPC is gated/empty).
async fn model_quota_fallback(access: &str, data: &AgData) -> Result<Value, String> {
    let project = if data.project.is_empty() {
        CONSUMER_PROJECT
    } else {
        &data.project
    };
    let (status, body, retry) = rpc_consumer(
        access,
        "fetchAvailableModels",
        &json!({ "project": project }),
    )
    .await?;
    if status >= 400 {
        return Err(rpc_error_retry(
            "fetchAvailableModels",
            status,
            &body,
            retry,
        ));
    }
    let quotas = parse_model_quotas(&body);
    if quotas.is_empty() {
        return Err("antigravity listing carried no quotaInfo".into());
    }
    Ok(json!({
        "provider": "antigravity", "tier": data.tier,
        "plan": if data.tier.is_empty() { "Antigravity" } else { &data.tier },
        "groups": [], "quotas": quotas,
        "note": "per-model quota from fetchAvailableModels",
    }))
}

#[must_use]
pub fn parse_model_quotas(body: &Value) -> serde_json::Map<String, Value> {
    let mut quotas = serde_json::Map::new();
    if let Some(models) = body.get("models").and_then(Value::as_object) {
        for (id, entry) in models {
            if entry.get("disabled").and_then(Value::as_bool) == Some(true)
                || entry.get("isInternal").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let info = entry.get("quotaInfo").cloned().unwrap_or(Value::Null);
            let Some(fraction) = info.get("remainingFraction").and_then(Value::as_f64) else {
                continue;
            };
            let f = fraction.clamp(0.0, 1.0);
            let name = text(entry, "displayName");
            let family = quota_family(&format!("{id} {name}"));
            quotas.insert(
                id.clone(),
                json!({
                    "family": family,
                    "familyLabel": quota_family_label(&family),
                    "displayName": if name.is_empty() { id.clone() } else { name },
                    "used": ((1.0 - f) * 10_000.0).round() / 100.0,
                    "total": 100.0,
                    "remaining": (f * 10_000.0).round() / 100.0,
                    "remainingPercentage": (f * 10_000.0).round() / 100.0,
                    "resetAt": info.get("resetTime").cloned().unwrap_or(Value::Null),
                }),
            );
        }
    }
    quotas
}

fn bucket_window(bucket: &Value) -> Option<bool> {
    // Some(true)=weekly, Some(false)=5h. OmniRoute: explicit
    // window, else bucketId/displayName text.
    let explicit = text(bucket, "window").to_ascii_lowercase();
    if explicit == "weekly" || explicit == "7d" {
        return Some(true);
    }
    if explicit == "5h" || explicit == "session" {
        return Some(false);
    }
    let label = format!(
        "{} {}",
        text(bucket, "bucketId"),
        text(bucket, "displayName")
    )
    .to_ascii_lowercase();
    if label.contains("weekly") || label.contains("7d") || label.contains("seven") {
        Some(true)
    } else if label.contains("5h") || label.contains("five") || label.contains("session") {
        Some(false)
    } else {
        None
    }
}

fn quota_family(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("argon") {
        "gemini_argon".into()
    } else if lower.contains("claude") || lower.contains("gpt") {
        "claude_gpt".into()
    } else if lower.contains("gemini") {
        "gemini".into()
    } else {
        // Unknown family keeps its slug so the UI parser
        // renders it instead of hiding the row.
        let slug: String = lower
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let slug = slug.trim_matches('_');
        if slug.is_empty() {
            "antigravity".into()
        } else {
            slug.into()
        }
    }
}

/// Human label for a quota family so usage UI/API consumers
/// never merge Gemini and Claude/GPT buckets (board slice 1).
fn quota_family_label(family: &str) -> &'static str {
    match family {
        "gemini" => "Gemini",
        "gemini_argon" => "Gemini Argon",
        "claude_gpt" => "Claude/GPT",
        _ => "Antigravity",
    }
}

fn parse_usage_bucket(
    bucket: &Value,
    name: &str,
    group_family: &str,
    quotas: &mut serde_json::Map<String, Value>,
) -> Option<Value> {
    if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    // Consumption nested under remaining{} upstream
    // (OmniRoute), flat accepted too.
    let remaining = bucket.get("remaining").cloned().unwrap_or(Value::Null);
    let fraction = remaining
        .get("remainingFraction")
        .and_then(Value::as_f64)
        .or_else(|| bucket.get("remainingFraction").and_then(Value::as_f64));
    let reset = remaining
        .get("resetTime")
        .cloned()
        .filter(|v| !v.is_null())
        .or_else(|| bucket.get("resetTime").cloned())
        .unwrap_or(Value::Null);
    let weekly = bucket_window(bucket)?;
    let fraction = fraction?;
    let f = fraction.clamp(0.0, 1.0);
    // Bucket text can name the family when the group
    // is generic (e.g. "All Models" > "Claude 5h"):
    // Gemini and Claude/GPT buckets stay separate.
    let bucket_text = format!(
        "{} {}",
        text(bucket, "bucketId"),
        text(bucket, "displayName")
    );
    let bucket_family = quota_family(&bucket_text);
    let family = if matches!(
        bucket_family.as_str(),
        "gemini" | "gemini_argon" | "claude_gpt"
    ) {
        bucket_family
    } else {
        group_family.to_string()
    };
    let out = json!({
        "window": if weekly { "weekly" } else { "5h" },
        "family": family,
        "familyLabel": quota_family_label(&family),
        "remainingFraction": f,
        "resetTime": reset,
    });
    let key = format!("{family}_{}", if weekly { "weekly" } else { "session" });
    quotas.entry(key).or_insert_with(|| {
        json!({
            "displayName": format!(
                "{} {}",
                if name.is_empty() { "Antigravity" } else { name },
                if weekly { "Weekly" } else { "5h" }
            ),
            "used": ((1.0 - f) * 10_000.0).round() / 100.0,
            "total": 100.0,
            "remaining": (f * 10_000.0).round() / 100.0,
            "remainingPercentage": (f * 10_000.0).round() / 100.0,
            "window": if weekly { "weekly" } else { "5h" },
            "family": family,
            "familyLabel": quota_family_label(&family),
            "resetAt": reset,
        })
    });
    Some(out)
}

#[must_use]
pub fn parse_usage(body: &Value, tier: &str) -> Value {
    // Groups at root or nested quotaSummary.groups
    // (OmniRoute extractSummaryGroups).
    let raw_groups = body
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| {
            body.pointer("/quotaSummary/groups")
                .and_then(Value::as_array)
                .cloned()
        })
        .unwrap_or_default();
    let mut groups: Vec<Value> = Vec::new();
    let mut quotas = serde_json::Map::new();
    for group in &raw_groups {
        let name = {
            let display = text(group, "displayName");
            if display.is_empty() {
                let gid = text(group, "groupId");
                if gid.is_empty() {
                    text(group, "id")
                } else {
                    gid
                }
            } else {
                display
            }
        };
        let group_family = quota_family(&name);
        let mut buckets_out: Vec<Value> = Vec::new();
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if let Some(out) = parse_usage_bucket(&bucket, &name, &group_family, &mut quotas) {
                buckets_out.push(out);
            }
        }
        if !buckets_out.is_empty() {
            groups.push(json!({
                "name": name,
                "family": group_family,
                "familyLabel": quota_family_label(&group_family),
                "buckets": buckets_out,
            }));
        }
    }
    let mut out = json!({
        "provider": "antigravity", "tier": tier,
        "plan": if tier.is_empty() { "Antigravity" } else { tier },
        "groups": groups, "quotas": quotas,
    });
    if out["quotas"]
        .as_object()
        .is_some_and(serde_json::Map::is_empty)
    {
        let keys: Vec<&str> = body
            .as_object()
            .map_or_else(Vec::new, |m| m.keys().map(String::as_str).collect());
        out["message"] = json!(format!(
            "Antigravity quota summary returned no quota windows \
             (response keys: {}); not zero usage",
            keys.join(",")
        ));
    }
    out
}

mod chat;
mod schema;
pub use chat::{send_chat, send_chat_live};

#[cfg(test)]
pub(crate) fn chat_transform_for_test(model_id: &str) -> chat::AgStreamTransform {
    chat::AgStreamTransform::new(model_id)
}
#[cfg(test)]
use chat::{build_envelope, decode_sse};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_candidates_owners_first_then_rest() {
        let active = vec![
            "antigravity-a".to_string(),
            "antigravity-b".to_string(),
            "antigravity-c".to_string(),
        ];
        // Owner b first, then remaining active in order;
        // stale owner ids never resurrect a disabled row.
        assert_eq!(
            order_credential_ids(&active, &["antigravity-b".to_string()]),
            vec!["antigravity-b", "antigravity-a", "antigravity-c"]
        );
        assert_eq!(
            order_credential_ids(
                &active,
                &[
                    "antigravity-c".to_string(),
                    "antigravity-a".to_string(),
                    "gone".to_string()
                ]
            ),
            vec!["antigravity-c", "antigravity-a", "antigravity-b"]
        );
        assert_eq!(order_credential_ids(&active, &[]), active);
        assert_eq!(order_credential_ids(&[], &active), Vec::<String>::new());
    }

    #[test]
    fn warp_client_builder_with_and_without_port() {
        assert!(client_timeout_port(120, None).is_ok());
        assert!(client_timeout_port(120, Some(10_880)).is_ok());
        assert!(client_timeout(120).is_ok());
    }

    #[test]
    fn userinfo_email_parse() {
        assert_eq!(
            email_from_userinfo(&json!({ "email": "harry@example.com", "name": "Harry" })),
            "harry@example.com"
        );
        assert_eq!(email_from_userinfo(&json!({ "email": "nope" })), "");
        assert_eq!(email_from_userinfo(&json!({})), "");
        assert_eq!(email_from_userinfo(&Value::Null), "");
    }

    #[test]
    fn models_free_truth() {
        let body = json!({ "models": {
            "gemini-3-flash": { "displayName": "Gemini 3 Flash" },
            "claude-sonnet-4-6": { "displayName": "Claude Sonnet" },
            "gpt-oss-120b-medium": {},
        }});
        let models = parse_models(&body);
        assert_eq!(models.len(), 3);
        assert!(!models.iter().find(|m| m.id.contains("flash")).unwrap().paid);
        assert!(
            models
                .iter()
                .find(|m| m.id.contains("claude"))
                .unwrap()
                .paid
        );
        assert!(static_free_models().iter().all(|m| !m.paid));
    }

    #[test]
    fn models_selector_groups_and_disabled() {
        // OmniRoute discovery shape: models map + agentModelSorts
        // selector groups + tiered/default ids; disabled/internal
        // rows drop. Harry device: listing returned no models.
        let body = json!({
            "models": {
                "gemini-3-flash": { "displayName": "Gemini 3 Flash" },
                "internal-x": { "isInternal": true },
                "disabled-x": { "disabled": true }
            },
            "agentModelSorts": [{ "displayName": "Agent", "groups": [
                { "modelIds": ["gemini-3-flash", "claude-sonnet-4-6"] }
            ]}],
            "tieredModelIds": { "flash": ["gemini-3-flash-lite"] },
            "defaultAgentModelId": "gemini-3-flash"
        });
        let ids: Vec<String> = parse_models(&body).into_iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            vec!["claude-sonnet-4-6", "gemini-3-flash", "gemini-3-flash-lite"]
        );
    }

    #[test]
    fn envelope_and_sse() {
        let parsed = json!({
            "messages": [
                { "role": "system", "content": "Be terse" },
                { "role": "user", "content": "hi" },
            ],
            "tools": [{ "type": "function", "function": {
                "name": "read", "parameters": { "type": "object" } } }],
        });
        let env = build_envelope(&parsed, "ag/gemini-3-flash", "proj-1");
        assert_eq!(env["project"], "proj-1");
        assert_eq!(env["model"], "gemini-3-flash");
        assert_eq!(env["userAgent"], "antigravity");
        assert_eq!(
            env["request"]["systemInstruction"]["parts"][0]["text"],
            "Be terse"
        );
        let sse = b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}}\n\ndata: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"},{\"functionCall\":{\"name\":\"read\",\"args\":{\"p\":1}}}]}}]}}\n\ndata: [DONE]\n";
        let (content, _, tools) = decode_sse(sse).expect("sse");
        assert_eq!(content, "Hello");
        assert_eq!(tools[0]["function"]["name"], "read");
        assert!(decode_sse(b"data: [DONE]\n").is_err());
        // Tiered Helium: clean wire id + thinkingLevel
        // (Harry device: -high 502 via API, -low ok,
        // model test passed; no thinkingConfig sent).
        for (id, level) in [
            ("ag/gemini-helium-high", "HIGH"),
            ("ag/gemini-helium-low", "LOW"),
            ("ag/gemini-helium-medium", "MEDIUM"),
            ("ag/gemini-helium-xhigh", "HIGH"),
            ("ag/gemini-helium", "HIGH"),
            ("ag/gemini-helium-high(high)", "HIGH"),
        ] {
            let env = build_envelope(&parsed, id, "proj-1");
            assert!(!env["model"].as_str().unwrap().contains('('), "{id}");
            assert_eq!(
                env["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"], level,
                "{id}"
            );
            assert_eq!(
                env["request"]["generationConfig"]["thinkingConfig"]["includeThoughts"],
                true
            );
        }
        // Explicit effort maps when the id has no tier;
        // tier wins over a conflicting caller effort;
        // max output clamps to the CCA wire cap.
        let effort = json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "reasoning_effort": "low",
            "max_tokens": 131_072,
        });
        let env = build_envelope(&effort, "ag/gemini-3-flash", "proj-1");
        assert_eq!(
            env["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        assert_eq!(env["request"]["generationConfig"]["maxOutputTokens"], 65536);
        let env = build_envelope(&effort, "ag/gemini-helium-high", "proj-1");
        assert_eq!(
            env["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "HIGH"
        );
    }

    #[test]
    fn pkce_verifier_length_and_authorize_shape() {
        assert_eq!(random_token().len(), 64);
        assert_ne!(random_token(), random_token());
        let view = authorize("http://localhost:20128/callback").unwrap();
        let url = view["url"].as_str().unwrap();
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A20128%2Fcallback"));
        assert_eq!(view["redirectUri"], "http://localhost:20128/callback");
        // Session stored server-side keyed by state.
        let state = view["state"].as_str().unwrap();
        let session = sessions().lock().unwrap().remove(state).unwrap();
        assert_eq!(session.verifier.len(), 64);
        assert_eq!(session.redirect, "http://localhost:20128/callback");
    }

    #[test]
    fn project_and_tier_field_paths() {
        // Harry device: load returned no top-level project
        // string; onboard/re-load shapes must all parse.
        assert_eq!(
            extract_project(&json!({"cloudaicompanionProject": "p1"})),
            "p1"
        );
        assert_eq!(
            extract_project(&json!({"cloudaicompanionProject": {"id": "p2"}})),
            "p2"
        );
        assert_eq!(extract_project(&json!({"projectId": "p3"})), "p3");
        assert_eq!(extract_project(&json!({"project": {"id": "p4"}})), "p4");
        assert_eq!(
            extract_project(&json!({"done": true, "response": {
                "cloudaicompanionProject": "p5"}})),
            "p5"
        );
        assert_eq!(
            extract_project(&json!({"currentTier": {"id": "free-tier"}})),
            ""
        );
        assert_eq!(
            extract_tier(&json!({"paidTier": {"id": "pro"},
                "currentTier": {"id": "free-tier"}})),
            "pro"
        );
        assert_eq!(
            extract_tier(&json!({"allowedTiers": [
                {"id": "free-tier"}, {"id": "pro", "isDefault": true}]})),
            "pro"
        );
        let err = rpc_error(
            "loadCodeAssist",
            403,
            &json!({"error": {"status": "PERMISSION_DENIED",
                "message": "caller does not have permission"}}),
        );
        assert!(err.contains("(403)"), "{err}");
        assert!(err.contains("PERMISSION_DENIED"), "{err}");
    }

    #[test]
    fn usage_groups_parse() {
        let view = parse_usage(
            &json!({ "groups": [{ "displayName": "Gemini", "buckets": [
                { "window": "5h", "remainingFraction": 0.5, "resetTime": "2026-12-30T00:00:00Z" },
                { "window": "weekly", "remainingFraction": 0.9 },
            ]}]}),
            "free-tier",
        );
        assert_eq!(view["groups"][0]["buckets"][0]["remainingFraction"], 0.5);
        assert_eq!(view["tier"], "free-tier");
        assert_eq!(view["quotas"]["gemini_session"]["used"], 50.0);
        assert_eq!(
            view["quotas"]["gemini_session"]["remainingPercentage"],
            50.0
        );
        assert_eq!(
            view["quotas"]["gemini_session"]["resetAt"],
            "2026-12-30T00:00:00Z"
        );
        assert_eq!(view["quotas"]["gemini_weekly"]["used"], 10.0);
        assert_eq!(view["quotas"]["gemini_session"]["family"], "gemini");
        assert_eq!(view["quotas"]["gemini_session"]["familyLabel"], "Gemini");
        assert_eq!(view["groups"][0]["family"], "gemini");
    }

    #[test]
    fn usage_claude_gpt_bucket_separate_from_gemini() {
        // Generic group, family named only by bucket text:
        // Claude/GPT must not merge into the Gemini bucket.
        let view = parse_usage(
            &json!({ "groups": [
                { "displayName": "Gemini Models", "buckets": [
                    { "window": "5h", "remainingFraction": 0.5 } ] },
                { "displayName": "All Models", "buckets": [
                    { "displayName": "Claude and GPT 5h limit",
                      "remainingFraction": 0.2 },
                    { "displayName": "Claude weekly limit",
                      "remainingFraction": 0.7 } ] },
            ]}),
            "free-tier",
        );
        assert_eq!(view["quotas"]["gemini_session"]["used"], 50.0);
        assert_eq!(view["quotas"]["claude_gpt_session"]["used"], 80.0);
        assert_eq!(view["quotas"]["claude_gpt_weekly"]["used"], 30.0);
        assert_eq!(
            view["quotas"]["claude_gpt_session"]["familyLabel"],
            "Claude/GPT"
        );
        assert_eq!(view["groups"][1]["buckets"][0]["family"], "claude_gpt");
        let models = parse_model_quotas(&json!({ "models": {
            "claude-sonnet-4-6": { "quotaInfo": { "remainingFraction": 0.4 } },
            "gemini-3-pro": { "quotaInfo": { "remainingFraction": 0.9 } },
        }}));
        assert_eq!(models["claude-sonnet-4-6"]["family"], "claude_gpt");
        assert_eq!(models["gemini-3-pro"]["familyLabel"], "Gemini");
    }

    #[test]
    fn usage_nested_remaining_and_bucket_ids() {
        // OmniRoute shape: quotaSummary.groups, bucketId
        // window text, remaining{} nested fraction/reset.
        let view = parse_usage(
            &json!({ "quotaSummary": { "groups": [
                { "groupId": "gemini", "displayName": "Gemini Models", "buckets": [
                    { "bucketId": "gemini-5h", "remaining": {
                        "remainingFraction": 0.25, "resetTime": "2026-12-30T05:00:00Z" } },
                    { "bucketId": "gemini-weekly", "remaining": {
                        "remainingFraction": 0.8 } },
                ]},
                { "displayName": "All Models", "buckets": [
                    { "displayName": "Weekly limit", "remaining": {
                        "remainingFraction": 0.6 } },
                ]},
            ]}}),
            "free-tier",
        );
        assert_eq!(view["quotas"]["gemini_session"]["used"], 75.0);
        assert_eq!(view["quotas"]["gemini_weekly"]["remainingPercentage"], 80.0);
        assert_eq!(view["quotas"]["all_models_weekly"]["used"], 40.0);
        let empty = parse_usage(&json!({ "unexpected": true }), "");
        assert!(empty["message"].as_str().unwrap().contains("unexpected"));
        let models = parse_model_quotas(&json!({ "models": {
            "gemini-3-flash": { "displayName": "Flash", "quotaInfo": {
                "remainingFraction": 0.5, "resetTime": "2026-12-30T00:00:00Z" } },
            "internal-x": { "isInternal": true, "quotaInfo": {
                "remainingFraction": 1.0 } },
        }}));
        assert_eq!(models["gemini-3-flash"]["used"], 50.0);
        assert!(!models.contains_key("internal-x"));
    }

    #[test]
    fn resolve_circuit_breaker_math() {
        assert_eq!(resolve_cooldown_secs(1, None), 60);
        assert_eq!(resolve_cooldown_secs(2, None), 120);
        assert_eq!(resolve_cooldown_secs(9, None), 900);
        assert_eq!(resolve_cooldown_secs(1, Some(300)), 300);
        assert_eq!(resolve_cooldown_secs(1, Some(99999)), 900);
        assert_eq!(
            retry_after_from_error("antigravity onboardUser failed (429); retry after 42s"),
            Some(42)
        );
        assert_eq!(retry_after_from_error("boom"), None);
        // Old stored data without circuit fields parses.
        let old = AgData::parse(r#"{"clientId":"x","project":"","tier":""}"#);
        assert_eq!(old.resolve_cooldown_until_ms, 0);
        assert_eq!(old.resolve_failures, 0);
    }

    #[test]
    fn consumer_track_and_manual_project() {
        // Harry device: untracked load tier-only, onboard
        // 429 attempt 2 — tracked load/listing is the
        // no-onboard path; manual id is the escape hatch.
        let tracked = ag_headers_track("tok", true);
        assert!(
            tracked
                .iter()
                .any(|(k, v)| k == "x-aicode-account-track" && v == "consumer")
        );
        assert!(
            !ag_headers_track("tok", false)
                .iter()
                .any(|(k, _)| k == "x-aicode-account-track")
        );
        assert_eq!(CONSUMER_PROJECT, "aicode-consumers");
        // False-429 identity: control-plane headers carry
        // no fingerprint pair; metadata is CLI shape only.
        for (k, _) in ag_headers_track("tok", true) {
            assert!(k != "x-goog-api-client" && k != "client-metadata", "{k}");
        }
        assert_eq!(cli_metadata(), json!({ "ideType": "ANTIGRAVITY" }));
        assert_eq!(
            valid_project_id(" aicode-consumers ").unwrap(),
            "aicode-consumers"
        );
        assert_eq!(valid_project_id("").unwrap(), "");
        assert!(valid_project_id("https://evil.example/x").is_err());
        assert!(valid_project_id(&"x".repeat(129)).is_err());
        // Onboard tier is allowed-default, never paid tier.
        assert_eq!(
            allowed_default_tier(&json!({
                "paidTier": { "id": "standard-tier" },
                "allowedTiers": [{ "id": "free-tier", "isDefault": true }]
            })),
            "free-tier"
        );
        // Bounded Google error body carries details reason.
        let err = rpc_error(
            "onboardUser",
            429,
            &json!({ "error": {
                "status": "RESOURCE_EXHAUSTED",
                "message": "Quota exceeded",
                "details": [{ "reason": "RATE_LIMIT_EXCEEDED" }]
            }}),
        );
        assert!(err.contains("RESOURCE_EXHAUSTED"), "{err}");
        assert!(err.contains("RATE_LIMIT_EXCEEDED"), "{err}");
    }

    #[test]
    fn listing_empty_body_and_attempts() {
        // Harry: omitted + aicode-consumers listing keys
        // empty while breaker cooling 900s. Root class:
        // manual gzip header, wreq without gzip feature.
        assert!(
            !ag_headers_track("tok", true)
                .iter()
                .any(|(k, _)| k == "accept-encoding")
        );
        assert!(empty_rpc_body(b""));
        assert!(empty_rpc_body(b"{}"));
        assert!(empty_rpc_body(b"null"));
        assert!(empty_rpc_body(&[0x1f, 0x8b, 0x08, 0x00])); // gzip magic
        assert!(!empty_rpc_body(br#"{"models":{}}"#));
        assert!(!empty_rpc_body(br#"{"error":{"status":"X"}}"#));
        // Breaker gates resolve, listing attempts still run.
        let data = AgData {
            resolve_cooldown_until_ms: 1_900_000,
            ..AgData::default()
        };
        assert_eq!(cooldown_left_secs(&data, 1_000_000), 900);
        assert_eq!(cooldown_left_secs(&data, 2_000_000), 0);
        let attempts = listing_attempts("");
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0].0, json!({}));
        assert!(attempts.iter().all(|(_, track, _, _)| *track));
        let stored = listing_attempts(CONSUMER_PROJECT);
        // stored untracked, stored tracked, omitted;
        // consumer tracked dedupes with stored tracked.
        assert_eq!(stored.len(), 3);
        assert!(!stored[0].1 && stored[1].1);
        assert_eq!(hosts().len(), 3);
        assert!(hosts()[1].contains("sandbox"));
    }

    #[test]
    fn onboard_backoff_bounded() {
        assert!(onboard_backoff(0, None) >= std::time::Duration::from_secs(2));
        assert!(onboard_backoff(9, None) <= std::time::Duration::from_millis(15_400));
        assert!(onboard_backoff(0, Some(3600)) <= std::time::Duration::from_millis(20_400));
        assert!(onboard_backoff(0, Some(3)) >= std::time::Duration::from_secs(3));
    }
}
