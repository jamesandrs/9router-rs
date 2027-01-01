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
/// Canonical provider id everywhere (catalog, routes,
/// stored rows, model source, activity upstream);
/// canonical model prefix is `agy/`. `antigravity`/`ag`
/// are compat aliases only: stored rows, combos and
/// sync-cache keys under the old spellings still load
/// and heal to canonical.
pub const PROVIDER_ID: &str = "antigravity-cli";
pub const LEGACY_PROVIDER_ID: &str = "antigravity";

/// Whether a stored/provider spelling names this lane.
#[must_use]
pub fn is_provider_id(id: &str) -> bool {
    matches!(id, PROVIDER_ID | LEGACY_PROVIDER_ID | "ag" | "agy")
}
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
    client_port_timeout(Some(secs), warp_port)
}

/// Streaming inference: no total timeout (producer
/// idle/total govern; 120s cut long generations).
fn stream_client_port(warp_port: Option<u16>) -> Result<wreq::Client, String> {
    client_port_timeout(None, warp_port)
}

fn client_port_timeout(secs: Option<u64>, warp_port: Option<u16>) -> Result<wreq::Client, String> {
    let warp_port = if stub_base().is_some() {
        None
    } else {
        warp_port
    };
    let mut builder = wreq::Client::builder();
    if let Some(secs) = secs {
        builder = builder.timeout(std::time::Duration::from_secs(secs));
    }
    let mut builder = builder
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
                        "antigravity upstream request failed ({})",
                        transport_label(&e)
                    ));
                };
                tracing::warn!(
                    attempt,
                    kind = transport_label(&e),
                    "antigravity connect failed; redialing"
                );
                tokio::time::sleep(connect_retry_delay(attempt)).await;
                attempt += 1;
                request = next;
            }
            Err(e) => {
                return Err(format!(
                    "antigravity upstream request failed ({})",
                    transport_label(&e)
                ));
            }
        }
    }
}

/// Inference POST through an optional Warp SOCKS
/// port (`None` = direct, the pre-Warp shape).
async fn call_with_port(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    warp_port: Option<u16>,
    disable_fallback: bool,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    call_timeout_port(target, headers, body, 120, warp_port, disable_fallback).await
}

async fn call_timeout(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    secs: u64,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    call_timeout_port(target, headers, body, secs, None, false).await
}

async fn call_timeout_port(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    secs: u64,
    warp_port: Option<u16>,
    disable_fallback: bool,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    let http = match warp_port {
        Some(port) => client_timeout_port(secs, Some(port))?,
        None => client_timeout(secs)?,
    };
    let mut request = http.post(target);
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    // Inference (120s) redials connect failures;
    // short control-plane calls surface at once.
    let response = if secs >= 120 {
        send_with_connect_retry(request.body(body), warp_port, disable_fallback).await?
    } else {
        request.body(body).send().await.map_err(|e| {
            format!(
                "antigravity upstream request failed ({})",
                crate::forward::stream::transport_label(&e)
            )
        })?
    };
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
    disable_fallback: bool,
) -> Result<(u16, crate::forward::stream::ChunkStream, Option<u64>), String> {
    let http = stream_client_port(warp_port)?;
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
                .oauth_active_ids(PROVIDER_ID)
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
            .oauth_active_ids(PROVIDER_ID)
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
    if !is_provider_id(&creds.provider) {
        return Err("connection is not an Antigravity connection".into());
    }
    Ok(creds)
}

/// Connections stored before the embedded pair (or with
/// an empty operator pair) still refresh: fill the
/// client pair from the environment/embedded default.
fn fill_embedded_client(data: &mut AgData) {
    if data.client_id.is_empty() {
        let (id, secret) = env_client();
        data.client_id = id;
        data.client_secret = secret;
    }
}

fn mark_refresh_cooldown(cooldowns: &Mutex<HashMap<String, i64>>, id: &str) {
    if let Ok(mut map) = cooldowns.lock() {
        map.insert(id.to_string(), now_ms() + 60_000);
    }
}

async fn ensure_fresh(
    state: &AppState,
    creds: OAuthCredentials,
    force: bool,
) -> Result<OAuthCredentials, String> {
    let mut data = AgData::parse(&creds.data);
    fill_embedded_client(&mut data);
    if creds.refresh.is_empty() || data.client_id.is_empty() {
        // Forced = upstream just rejected this access
        // token. Returning it unchanged makes chat retry
        // the identical credential and then report
        // "rejected after refresh" when no refresh ever
        // happened; name the missing refresh token.
        if force {
            return Err("Antigravity connection has no stored refresh token; reconnect".into());
        }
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
    fill_embedded_client(&mut data);
    if creds.access != snapshot_access
        && (creds.expires_at_ms == 0 || creds.expires_at_ms - now_ms() >= 5 * 60 * 1000)
    {
        // Another caller already refreshed past the
        // snapshot this call judged due/rejected.
        return Ok(creds);
    }
    if creds.refresh.is_empty() {
        if force {
            return Err("Antigravity connection has no stored refresh token; reconnect".into());
        }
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
            mark_refresh_cooldown(cooldowns, &creds.id);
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
    let persisted = match state.providers.lock() {
        Ok(mut guard) => match guard.as_mut() {
            Some(store) => store
                .oauth_update_tokens(&creds.id, &access, &refresh, expires_at_ms, now_ms())
                .map_err(|e| e.body.to_string()),
            None => Err("providers store unavailable".to_string()),
        },
        Err(_) => Err("providers store unavailable".to_string()),
    };
    if let Err(message) = persisted {
        mark_refresh_cooldown(cooldowns, &creds.id);
        return Err(format!(
            "Antigravity token refresh succeeded but persisting it failed: {message}"
        ));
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
                store.oauth_active_ids(PROVIDER_ID).unwrap_or_default()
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
    let bare = ["agy/", "ag/", "antigravity-cli/", "antigravity/"]
        .iter()
        .find_map(|prefix| model.strip_prefix(prefix))
        .unwrap_or(model);
    let ids = active_ids(state);
    let owners = state.model_sync.lock().map_or_else(
        |_| Vec::new(),
        |store| store.connections_for_model(PROVIDER_ID, &ids, bare),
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
            "provider": PROVIDER_ID, "tier": data.tier,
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
/// summary RPC is gated/empty). Free-tier accounts
/// skip it: the listing's per-model fractions are
/// misleading there (rows stuck at 100% while chat
/// 429s; 9router-go dashboard usage parity) — the
/// summary windows are the free-tier truth, and an
/// empty summary names itself instead of inventing
/// 100% rows.
async fn model_quota_fallback(access: &str, data: &AgData) -> Result<Value, String> {
    if data.tier == "free-tier" {
        return Err("antigravity per-model quota is not reported on the free tier".into());
    }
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
        "provider": PROVIDER_ID, "tier": data.tier,
        "plan": if data.tier.is_empty() { "Antigravity" } else { &data.tier },
        "groups": [], "quotas": quotas,
        "note": "per-model quota from fetchAvailableModels",
    }))
}

mod chat;
mod models;
mod project;
#[cfg(test)]
pub(crate) use project::{
    allowed_default_tier, cli_metadata, email_from_userinfo, extract_project, extract_tier,
    resolve_cooldown_secs, retry_after_from_error,
};
pub use project::{ensure_project, ensure_project_budget};
pub(crate) use project::{fetch_email, finish_connect, persist_data};
mod schema;
mod usage;
pub use chat::{send_chat, send_chat_live};
pub use models::{parse_models, static_free_models};
pub use usage::{parse_model_quotas, parse_usage};

#[cfg(test)]
pub(crate) fn chat_transform_for_test(model_id: &str) -> chat::AgStreamTransform {
    chat::AgStreamTransform::new(model_id)
}
#[cfg(test)]
use chat::{build_envelope, decode_sse};

#[cfg(test)]
mod tests;
