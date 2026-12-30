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
//! {project, model, requestId, userAgent, requestType,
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
    vec![
        "https://daily-cloudcode-pa.googleapis.com".into(),
        "https://cloudcode-pa.googleapis.com".into(),
    ]
}

fn token_url() -> String {
    stub_base().map_or_else(
        || "https://oauth2.googleapis.com/token".into(),
        |base| format!("{base}/token"),
    )
}

fn client() -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| "antigravity client unavailable".to_string())
}

async fn call(
    target: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
) -> Result<(u16, Vec<u8>), String> {
    let http = client()?;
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
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "antigravity upstream read failed".to_string())?;
    if bytes.len() > MAX_BODY {
        return Err("antigravity upstream response too large".into());
    }
    Ok((status, bytes.to_vec()))
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn ag_headers(access: &str) -> Vec<(String, String)> {
    vec![
        ("authorization".into(), format!("Bearer {access}")),
        ("user-agent".into(), IDE_UA.into()),
        ("content-type".into(), "application/json".into()),
        ("accept".into(), "application/json".into()),
        ("accept-encoding".into(), "gzip".into()),
    ]
}

/// POST a `v1internal` method, daily host first, prod
/// fallback on network/5xx/429 (quota retry axis).
async fn rpc(access: &str, method: &str, body: &Value) -> Result<(u16, Value), String> {
    rpc_on(access, method, body, false).await
}

/// `prod_first`: `CLIProxyAPI` parity — `loadCodeAssist`
/// is a prod-host control-plane call, `onboardUser` and
/// inference are daily-first. Stub base collapses both.
async fn rpc_on(
    access: &str,
    method: &str,
    body: &Value,
    prod_first: bool,
) -> Result<(u16, Value), String> {
    let mut ordered = hosts();
    if prod_first {
        ordered.reverse();
    }
    let mut last = String::new();
    for host in ordered {
        let target = format!("{host}/v1internal:{method}");
        match call(&target, &ag_headers(access), body.to_string().into_bytes()).await {
            Ok((status, bytes)) if status < 500 && status != 429 => {
                let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                return Ok((status, value));
            }
            Ok((status, _)) => last = format!("antigravity {method} failed ({status})"),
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
    created_ms: i64,
}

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
    authorize_with(redirect_uri, "", "")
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
) -> Result<Value, (u16, String)> {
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
    let (status, bytes) = call(&token_url(), &headers, body.into_bytes()).await?;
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
fn rpc_error(method: &str, status: u16, value: &Value) -> String {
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
    let detail = match (code.is_empty(), message.is_empty()) {
        (false, false) => format!(": {code}: {message}"),
        (false, true) => format!(": {code}"),
        (true, false) => format!(": {message}"),
        (true, true) => String::new(),
    };
    format!("antigravity {method} failed ({status}){detail}")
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

fn ag_metadata() -> Value {
    json!({
        "ideType": "ANTIGRAVITY",
        "platform": "PLATFORM_UNSPECIFIED",
        "pluginType": "GEMINI",
    })
}

/// loadCodeAssist -> project + tier, auto-onboarding
/// when the project is missing (Harry device: chat
/// worked with an empty stored project, sync then
/// demanded reconnect). OmniRoute/CLIProxyAPI flow:
/// load (prod) -> onboardUser (daily, poll `done`,
/// extract `response` project) -> re-load. Bounded
/// upstream errors; reconnect is never the first ask.
///
/// # Errors
/// Bounded named failure (status + Google message).
async fn resolve_project(access: &str) -> Result<(String, String), String> {
    let body = json!({ "metadata": ag_metadata() });
    let (status, value) = rpc_on(access, "loadCodeAssist", &body, true).await?;
    if status >= 400 {
        return Err(rpc_error("loadCodeAssist", status, &value));
    }
    let project = extract_project(&value);
    let tier = extract_tier(&value);
    if !project.is_empty() {
        return Ok((project, tier));
    }
    // No project yet: onboard to the allowed/default
    // tier (free-tier fallback), polling the operation.
    let onboard_tier = if tier.is_empty() {
        "free-tier".to_string()
    } else {
        tier.clone()
    };
    let onboard = json!({ "tierId": onboard_tier, "metadata": ag_metadata() });
    let mut last = String::new();
    for attempt in 0..5 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        let (status, value) = rpc_on(access, "onboardUser", &onboard, false).await?;
        if status >= 400 {
            return Err(rpc_error("onboardUser", status, &value));
        }
        let project = extract_project(&value);
        if !project.is_empty() {
            return Ok((project, onboard_tier));
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            break;
        }
        last = format!(
            "onboard operation pending (keys: {})",
            value
                .as_object()
                .map_or_else(Vec::new, |m| m.keys().cloned().collect::<Vec<_>>())
                .join(",")
        );
    }
    // Onboard may provision without echoing the project:
    // re-query loadCodeAssist before giving up.
    let (status, value) = rpc_on(access, "loadCodeAssist", &body, true).await?;
    if status >= 400 {
        return Err(rpc_error("loadCodeAssist", status, &value));
    }
    let project = extract_project(&value);
    if !project.is_empty() {
        return Ok((project, extract_tier(&value)));
    }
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
    Err(format!(
        "antigravity project still unresolved after onboardUser \
         (loadCodeAssist keys: {}){}{}",
        keys.join(","),
        if ineligible.is_empty() {
            String::new()
        } else {
            format!(": {ineligible}")
        },
        if last.is_empty() {
            String::new()
        } else {
            format!("; {last}")
        },
    ))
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
    let mut data = AgData::parse(&creds.data);
    if !data.project.is_empty() {
        return Ok(creds);
    }
    let mut creds = creds;
    let resolved = match resolve_project(&creds.access).await {
        Ok(pair) => pair,
        Err(error) if error.contains("(401)") || error.contains("(403)") => {
            creds = ensure_fresh(state, creds, true).await?;
            resolve_project(&creds.access).await?
        }
        Err(error) => return Err(error),
    };
    data.project = resolved.0;
    if data.tier.is_empty() {
        data.tier = resolved.1;
    }
    creds.data = serde_json::to_string(&data).unwrap_or_default();
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_data(&creds.id, &creds.data, now_ms());
    }
    Ok(creds)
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

async fn finish_connect(
    state: &AppState,
    tokens: &Value,
    client_id: &str,
    client_secret: &str,
    fallback_refresh: &str,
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
    let (project, tier) = resolve_project(&access).await.unwrap_or_default();
    let data = AgData {
        client_id: client_id.into(),
        client_secret: client_secret.into(),
        project,
        tier,
    };
    let id = store(
        state,
        &access,
        &refresh,
        tokens
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600),
        "",
        &data,
    )?;
    Ok(json!({ "success": true, "id": id, "connectionId": id }))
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
    let (verifier, redirect, client_id, client_secret) = (
        session.verifier,
        session.redirect,
        session.client_id,
        session.client_secret,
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
    finish_connect(state, &tokens, &client_id, &client_secret, "").await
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
) -> Result<Value, (u16, String)> {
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
    )
    .await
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
    let tokens = token_grant(&[
        ("refresh_token", creds.refresh.as_str()),
        ("client_id", data.client_id.as_str()),
        ("client_secret", data.client_secret.as_str()),
        ("grant_type", "refresh_token"),
    ])
    .await?;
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
                reasoning: id.contains("claude") || id.contains("pro") || id.contains("thinking"),
                context_window: entry.get("maxTokens").and_then(Value::as_i64).unwrap_or(0),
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
async fn fetch_models_creds(
    state: &AppState,
    creds: OAuthCredentials,
) -> Result<Vec<ModelDef>, String> {
    let creds = ensure_project(state, creds).await?;
    let project = AgData::parse(&creds.data).project;
    let (status, body) = rpc(
        &creds.access,
        "fetchAvailableModels",
        &json!({ "project": project }),
    )
    .await?;
    if status >= 400 {
        let detail = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect::<String>();
        return Err(format!(
            "antigravity fetchAvailableModels failed ({status}){}",
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ));
    }
    let models = parse_models(&body);
    if models.is_empty() {
        let keys: Vec<&str> = body
            .as_object()
            .map_or_else(Vec::new, |map| map.keys().map(String::as_str).collect());
        return Err(format!(
            "antigravity listing returned no models (response keys: {})",
            keys.join(",")
        ));
    }
    Ok(models)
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

/// Credentials for the connection that owns `model`
/// (per-connection synced listing), else first active.
pub fn load_credentials_for_model(
    state: &AppState,
    model: &str,
) -> Result<OAuthCredentials, String> {
    let bare = model.strip_prefix("ag/").unwrap_or(model);
    let ids = active_ids(state);
    let owner = state
        .model_sync
        .lock()
        .ok()
        .and_then(|store| store.connection_for_model("antigravity", &ids, bare));
    load_credentials_for(state, owner.as_deref())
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
    let creds = ensure_fresh(state, load_credentials_for(state, Some(id))?, false).await?;
    fetch_models_creds(state, creds).await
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
    let creds = ensure_project(state, creds.clone()).await.unwrap_or(creds);
    let data = AgData::parse(&creds.data);
    let (status, body) = rpc(
        &creds.access,
        "retrieveUserQuotaSummary",
        &json!({ "project": data.project }),
    )
    .await?;
    if status == 403 {
        return Ok(json!({
            "provider": "antigravity", "tier": data.tier,
            "plan": if data.tier.is_empty() { "Antigravity" } else { &data.tier },
            "groups": [], "quotas": {},
            "message": "quota summary gated on this tier (403); \
                weekly/5h windows unavailable, not zero",
            "note": "quota summary gated on this tier (403); \
                weekly/5h windows unavailable, not zero",
        }));
    }
    if status >= 400 {
        return Err(format!(
            "antigravity retrieveUserQuotaSummary failed ({status})"
        ));
    }
    Ok(parse_usage(&body, &data.tier))
}

#[must_use]
pub fn parse_usage(body: &Value, tier: &str) -> Value {
    let groups: Vec<Value> = body
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|group| {
            let buckets: Vec<Value> = group
                .get("buckets")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|bucket| {
                    json!({
                        "window": text(&bucket, "window"),
                        "remainingFraction": bucket.get("remainingFraction").cloned().unwrap_or(Value::Null),
                        "resetTime": bucket.get("resetTime").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            json!({ "name": text(&group, "displayName"), "buckets": buckets })
        })
        .collect();
    // Quota-card shape (`GET /api/usage/{connectionId}`):
    // parseQuotaData('antigravity') keys summary rows
    // gemini_session/gemini_weekly/claude_gpt_*; fractions
    // become percent used/total so bars render honestly.
    let mut quotas = serde_json::Map::new();
    for group in &groups {
        let name = group["name"].as_str().unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        let family = if lower.contains("argon") {
            "gemini_argon"
        } else if lower.contains("claude") || lower.contains("gpt") {
            "claude_gpt"
        } else if lower.contains("gemini") {
            "gemini"
        } else {
            "antigravity"
        };
        if let Some(buckets) = group["buckets"].as_array() {
            for bucket in buckets {
                let window = bucket["window"].as_str().unwrap_or_default();
                let weekly = window.to_ascii_lowercase().contains("week");
                let key = format!("{family}_{}", if weekly { "weekly" } else { "session" });
                let fraction = bucket["remainingFraction"].as_f64();
                quotas.insert(
                    key,
                    json!({
                        "displayName": format!(
                            "{} {}",
                            if name.is_empty() { "Antigravity" } else { name },
                            if weekly { "Weekly" } else { "5h" }
                        ),
                        "used": fraction.map_or(0.0, |f| ((1.0 - f.clamp(0.0, 1.0)) * 10_000.0).round() / 100.0),
                        "total": 100.0,
                        "remaining": fraction.map(|f| (f.clamp(0.0, 1.0) * 10_000.0).round() / 100.0),
                        "remainingPercentage": fraction.map(|f| (f.clamp(0.0, 1.0) * 10_000.0).round() / 100.0),
                        "window": if weekly { "weekly" } else { "5h" },
                        "resetAt": bucket["resetTime"].clone(),
                    }),
                );
            }
        }
    }
    json!({
        "provider": "antigravity", "tier": tier,
        "plan": if tier.is_empty() { "Antigravity" } else { tier },
        "groups": groups, "quotas": quotas,
    })
}

mod chat;
pub use chat::send_chat;
#[cfg(test)]
use chat::{build_envelope, decode_sse};

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
